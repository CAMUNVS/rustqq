//! AI 生图：`/画 <提示词>`。
//!
//! 两条后端：
//! - API：任何 OpenAI 兼容的 `POST {base}/images/generations`（硅基流动、中转站等）
//! - ComfyUI：本机跑着的 ComfyUI，提交 API 格式工作流，轮询 /history 取图
//!
//! 生图动辄几十秒，一律丢后台线程，回来再发图。

use super::net;
use super::*;
use cpui::Ui;
use serde_json::{Value, json};

/// ComfyUI 默认工作流（SD1.5 文生图）。
/// 提示词位置写 `%PROMPT%`，尺寸用 `%WIDTH%` / `%HEIGHT%` 占位。
pub(super) const DEFAULT_WORKFLOW: &str = r#"{
  "3": {
    "class_type": "KSampler",
    "inputs": {
      "seed": 0, "steps": 24, "cfg": 7, "sampler_name": "euler",
      "scheduler": "normal", "denoise": 1,
      "model": ["4", 0], "positive": ["6", 0], "negative": ["7", 0], "latent_image": ["5", 0]
    }
  },
  "4": {
    "class_type": "CheckpointLoaderSimple",
    "inputs": { "ckpt_name": "v1-5-pruned-emaonly.safetensors" }
  },
  "5": {
    "class_type": "EmptyLatentImage",
    "inputs": { "width": %WIDTH%, "height": %HEIGHT%, "batch_size": 1 }
  },
  "6": {
    "class_type": "CLIPTextEncode",
    "inputs": { "text": "%PROMPT%", "clip": ["4", 1] }
  },
  "7": {
    "class_type": "CLIPTextEncode",
    "inputs": { "text": "lowres, bad anatomy, worst quality, watermark, text", "clip": ["4", 1] }
  },
  "8": {
    "class_type": "VAEDecode",
    "inputs": { "samples": ["3", 0], "vae": ["4", 2] }
  },
  "9": {
    "class_type": "SaveImage",
    "inputs": { "filename_prefix": "rustqq", "images": ["8", 0] }
  }
}"#;

pub struct AiDraw {
    enabled: bool,
    cfg: Cfg,
}

impl Default for AiDraw {
    fn default() -> Self {
        Self {
            enabled: true,
            cfg: Cfg::default(),
        }
    }
}

static DRAW_FIELDS: &[Field] = &[
    select(
        "backend",
        "生图后端",
        "换后端后记得保存",
        "API",
        &["API", "ComfyUI"],
    ),
    url(
        "api_base",
        "API 地址",
        "OpenAI 兼容的 /v1 地址",
        "https://api.siliconflow.cn/v1",
    ),
    secret("api_key", "API Key", "只存在本机 data/ai-draw.json"),
    text(
        "api_model",
        "API 模型",
        "",
        "black-forest-labs/FLUX.1-schnell",
    ),
    select(
        "size",
        "图片尺寸",
        "",
        "1024x1024",
        &["1024x1024", "768x1024", "1024x768", "512x512"],
    ),
    url(
        "comfy_url",
        "ComfyUI 地址",
        "本机默认 8188",
        "http://127.0.0.1:8188",
    ),
    multi(
        "workflow",
        "ComfyUI 工作流",
        "提示词位置写 %PROMPT%，尺寸 %WIDTH% / %HEIGHT%",
        DEFAULT_WORKFLOW,
        12,
    ),
];

static DRAW_CMDS: &[Cmd] = &[Cmd {
    name: "画",
    aliases: &["draw", "生图"],
    usage: "/画 <提示词>",
    desc: "AI 生图（API 或本机 ComfyUI）",
    cooldown: 20,
}];

/// JSON 字符串转义（往工作流模板里塞提示词用）。
fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

fn trim_base(s: &str) -> String {
    s.trim().trim_end_matches('/').to_string()
}

/// 标准 base64 解码（兼容 url-safe 与换行），不引第三方 crate。
fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for c in s.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' || c == b' ' {
            continue;
        }
        let Some(v) = val(c) else {
            return Err(format!("图片数据里有非法字符：{}", c as char));
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// POST JSON，非 2xx 也把响应体带回来，好让用户看见错在哪。
fn post_json(
    url: &str,
    headers: &[(&str, String)],
    body: &str,
    timeout: u64,
) -> Result<Value, String> {
    let mut req = ureq::post(url)
        .set("User-Agent", net::UA)
        .set("Content-Type", "application/json")
        .timeout(std::time::Duration::from_secs(timeout));
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let resp = match req.send_string(body) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let t = r.into_string().unwrap_or_default();
            return Err(format!(
                "HTTP {code}：{}",
                t.chars().take(200).collect::<String>()
            ));
        }
        Err(e) => return Err(format!("请求失败: {e}")),
    };
    let t = resp
        .into_string()
        .map_err(|e| format!("读取响应失败: {e}"))?;
    serde_json::from_str(&t).map_err(|e| format!("解析响应失败: {e}"))
}

fn get_json(url: &str, timeout: u64) -> Result<Value, String> {
    let (body, _) = net::get_bytes(url, timeout, 8, &[])?;
    let t = String::from_utf8_lossy(&body);
    serde_json::from_str(&t).map_err(|e| format!("解析响应失败: {e}"))
}

/// 一次图片请求；response_format 允许省略，兼容只认 b64_json 或拒绝该字段的中转站。
/// `references` 是本地参考图路径列表，按 data URI 放进 `image` 字段；
/// 单张时是字符串，多张时是数组，方便景点图 + 角色立绘一起发。
fn api_request(
    base: &str,
    key: &str,
    model: &str,
    size: &str,
    prompt: &str,
    response_format: Option<&str>,
    references: &[String],
) -> Result<Value, String> {
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": size
    });
    if let Some(format) = response_format {
        body["response_format"] = json!(format);
    }
    if !references.is_empty() {
        let mut images = Vec::with_capacity(references.len());
        for path in references {
            let bytes = std::fs::read(path).map_err(|e| format!("读取参考图失败：{e}"))?;
            if bytes.is_empty() {
                return Err("参考图是空文件".into());
            }
            if bytes.len() > 20 * 1024 * 1024 {
                return Err("参考图超过 20MB，先压缩再试".into());
            }
            let mime = image_mime(path);
            images.push(format!("data:{mime};base64,{}", b64_encode(&bytes)));
        }
        // Synthorai/OpenAI 兼容站：image 字段支持 base64、data URI，也支持数组。
        body["image"] = if images.len() == 1 {
            json!(images[0])
        } else {
            json!(images)
        };
    }
    post_json(
        &format!("{}/images/generations", trim_base(base)),
        &[("Authorization", format!("Bearer {}", key.trim()))],
        &body.to_string(),
        120,
    )
}

fn is_apiyi(base: &str) -> bool {
    base.to_ascii_lowercase().contains("apiyi.com")
}

fn gemini_ratio(size: &str) -> &'static str {
    match size.trim().to_ascii_lowercase().as_str() {
        "1024x1536" | "768x1152" => "2:3",
        "1536x1024" | "1152x768" => "3:2",
        "768x1024" => "3:4",
        "1024x768" => "4:3",
        "1024x1792" | "720x1280" => "9:16",
        "1792x1024" | "1280x720" => "16:9",
        _ => "1:1",
    }
}

fn gemini_size(size: &str) -> &'static str {
    let s = size.trim().to_ascii_lowercase();
    if s.contains("4096") || s.contains("4k") {
        "4K"
    } else if s.contains("2048") || s.contains("2k") {
        "2K"
    } else {
        "1K"
    }
}

/// API易的 Nano Banana 3 走 Gemini 原生 generateContent，不走 OpenAI 的 images/generations。
fn gemini_generate(
    base: &str,
    key: &str,
    model: &str,
    size: &str,
    prompt: &str,
    references: &[String],
) -> Result<String, String> {
    let root = trim_base(base);
    let root = root.strip_suffix("/v1beta").unwrap_or(&root);
    let root = root.strip_suffix("/v1").unwrap_or(root);
    let url = format!("{root}/v1beta/models/{model}:generateContent");

    let mut parts = vec![json!({ "text": prompt })];
    for (i, path) in references.iter().enumerate() {
        let bytes = std::fs::read(path).map_err(|e| format!("读取参考图失败：{e}"))?;
        if bytes.is_empty() {
            return Err("参考图是空文件".into());
        }
        if bytes.len() > 20 * 1024 * 1024 {
            return Err("参考图超过 20MB，先压缩再试".into());
        }
        let label = if references.len() >= 2 && i == 0 {
            "scenery reference photo"
        } else if references.len() >= 2 && i == 1 {
            "character front-view reference image"
        } else {
            "reference image"
        };
        parts.push(json!({ "text": label }));
        parts.push(json!({
            "inlineData": {
                "mimeType": image_mime(path),
                "data": b64_encode(&bytes)
            }
        }));
    }

    let body = json!({
        "contents": [{ "parts": parts }],
        "generationConfig": {
            "responseModalities": ["IMAGE"],
            "imageConfig": {
                "aspectRatio": gemini_ratio(size),
                "imageSize": gemini_size(size)
            }
        }
    });
    let v = post_json(
        &url,
        &[("Authorization", format!("Bearer {}", key.trim()))],
        &body.to_string(),
        360,
    )?;
    let parts = v
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!(
                "Gemini 没返回内容：{}",
                v.to_string().chars().take(240).collect::<String>()
            )
        })?;
    for p in parts {
        if let Some(data) = p.pointer("/inlineData/data").and_then(Value::as_str) {
            return save_b64_image(&b64_decode(data)?);
        }
    }
    Err(format!(
        "Gemini 响应里没有图片：{}",
        v.to_string().chars().take(240).collect::<String>()
    ))
}

fn save_b64_image(bytes: &[u8]) -> Result<String, String> {
    let dir = crate::util::app_dir().join("data").join("media");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败: {e}"))?;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("draw-{ms}.png"));
    std::fs::write(&path, bytes).map_err(|e| format!("写文件失败: {e}"))?;
    Ok(path.to_string_lossy().into_owned())
}

fn image_mime(path: &str) -> &'static str {
    let p = path.to_ascii_lowercase();
    if p.ends_with(".png") {
        "image/png"
    } else if p.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

/// 标准 base64 编码；参考图要作为 data URI 发给图生图接口。
fn b64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
            | chunk.get(2).copied().unwrap_or(0) as u32;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// API 后端：OpenAI 兼容 images/generations。
pub(super) fn gen_by_api(
    base: &str,
    key: &str,
    model: &str,
    size: &str,
    prompt: &str,
    references: &[String],
) -> Result<String, String> {
    if key.trim().is_empty() {
        return Err("还没填 API Key（插件设置里填）".into());
    }
    if is_apiyi(base) && model.to_ascii_lowercase().starts_with("gemini-") {
        return gemini_generate(base, key, model, size, prompt, references);
    }
    // 多数 OpenAI 兼容站支持 url；Banana 这类只出 b64 的站会拒绝 url，
    // 这时自动退回 b64_json，再不行就完全省略该字段。
    let v = api_request(base, key, model, size, prompt, Some("url"), references).or_else(|e| {
        if e.contains("url_not_supported") || e.contains("response_format") {
            api_request(base, key, model, size, prompt, Some("b64_json"), references)
                .or_else(|_| api_request(base, key, model, size, prompt, None, references))
        } else {
            Err(e)
        }
    })?;
    let item = v.pointer("/data/0").ok_or_else(|| {
        format!(
            "没有拿到图片：{}",
            v.to_string().chars().take(200).collect::<String>()
        )
    })?;
    if let Some(url) = item
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return net::download_image(url, "draw", 60);
    }
    if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
        return save_b64_image(&b64_decode(b64)?);
    }
    Err("接口既没返回 url 也没返回 b64_json".into())
}

/// ComfyUI 后端：提交工作流 → 轮询 history → 取图。
/// `reference` 用于工作流里的 `%IMAGE%` 占位；没有 LoadImage 的工作流可以不放这个占位。
pub(super) fn gen_by_comfy(
    base: &str,
    workflow: &str,
    size: &str,
    prompt: &str,
    reference: Option<&str>,
) -> Result<String, String> {
    let base = trim_base(base);
    let (w, h) = size.split_once('x').unwrap_or(("1024", "1024"));
    if workflow.contains("%IMAGE%") && reference.is_none() {
        return Err("工作流用了 %IMAGE%，但这次没找到参考图".into());
    }
    let image = reference.unwrap_or("");
    let filled = workflow
        .replace("%PROMPT%", &esc(prompt))
        .replace("%WIDTH%", w)
        .replace("%HEIGHT%", h)
        .replace("%IMAGE%", &esc(image));
    let mut wf: Value = serde_json::from_str(&filled)
        .map_err(|e| format!("工作流不是合法 JSON：{e}（改完设置要点保存）"))?;
    // 每次换个种子，不然同提示词永远同一张
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64 % 1_000_000_000)
        .unwrap_or(1);
    if let Some(obj) = wf.as_object_mut() {
        for (_, node) in obj.iter_mut() {
            if node.get("class_type").and_then(Value::as_str) == Some("KSampler") {
                if let Some(inputs) = node.get_mut("inputs").and_then(Value::as_object_mut) {
                    inputs.insert("seed".into(), json!(seed));
                }
            }
        }
    }
    let body = json!({ "prompt": wf, "client_id": "rustqq" }).to_string();
    let v = post_json(&format!("{base}/prompt"), &[], &body, 30)?;
    let pid = v
        .get("prompt_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "ComfyUI 没返回 prompt_id：{}",
                v.to_string().chars().take(200).collect::<String>()
            )
        })?
        .to_string();

    // 轮询结果，最多等 3 分钟
    for _ in 0..180 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let hist = match get_json(&format!("{base}/history/{pid}"), 15) {
            Ok(h) => h,
            Err(_) => continue,
        };
        let Some(entry) = hist.get(&pid) else {
            continue;
        };
        let Some(outputs) = entry.get("outputs").and_then(Value::as_object) else {
            continue;
        };
        for (_, node) in outputs {
            let Some(imgs) = node.get("images").and_then(Value::as_array) else {
                continue;
            };
            if let Some(img) = imgs.first() {
                let filename = img.get("filename").and_then(Value::as_str).unwrap_or("");
                let sub = img.get("subfolder").and_then(Value::as_str).unwrap_or("");
                let ty = img.get("type").and_then(Value::as_str).unwrap_or("output");
                if filename.is_empty() {
                    continue;
                }
                let url = format!(
                    "{base}/view?filename={}&subfolder={}&type={}",
                    urlencode(filename),
                    urlencode(sub),
                    ty
                );
                return net::download_image(&url, "comfy", 60);
            }
        }
    }
    Err("ComfyUI 等了 3 分钟还没出图（看下控制台是不是在排队或报错）".into())
}

fn urlencode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                o.push(b as char)
            }
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

impl Plugin for AiDraw {
    fn id(&self) -> &'static str {
        "ai-draw"
    }
    fn name(&self) -> &'static str {
        "AI 生图"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "发 /画 加描述出图，支持在线 API 和本机 ComfyUI"
    }
    fn mark(&self) -> &'static str {
        "画"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        DRAW_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        DRAW_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        let prompt = args.trim().to_string();
        if prompt.is_empty() {
            return vec![Out::text("用法：/画 一只在雨里打伞的鲸鱼少女")];
        }
        if prompt.chars().count() > 800 {
            return vec![Out::text("提示词太长了，控制在 800 字以内")];
        }
        let backend = self.cfg.s("backend").to_string();
        let base = self.cfg.s("api_base").to_string();
        let key = self.cfg.s("api_key").to_string();
        let model = self.cfg.s("api_model").to_string();
        let size = self.cfg.s("size").to_string();
        let comfy = self.cfg.s("comfy_url").to_string();
        let wf = self.cfg.s("workflow").to_string();
        let label = format!("生图·{backend}");
        let job = move || -> Result<Out, String> {
            let path = if backend == "ComfyUI" {
                gen_by_comfy(&comfy, &wf, &size, &prompt, None)?
            } else {
                gen_by_api(&base, &key, &model, &size, &prompt, &[])?
            };
            Ok(Out::image(path))
        };
        vec![
            Out::text("收到，开始画…（慢的话要等半分钟）"),
            Out::Task {
                label,
                job: Box::new(job),
            },
        ]
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        let b = self.cfg.s("backend").to_string();
        if b == "ComfyUI" {
            ui.text("ComfyUI：先在本机把 ComfyUI 跑起来（默认 127.0.0.1:8188），工作流里模型名要跟你机器上的 checkpoint 一致。")
                .text_sm()
                .muted();
        } else {
            ui.text(
                "API：任何 OpenAI 兼容的 /images/generations 都行；Key 只存在本机，不会传别处。",
            )
            .text_sm()
            .muted();
        }
        ui.text("尺寸只对 API 生效，ComfyUI 用工作流里的 %WIDTH% / %HEIGHT% 占位。")
            .text_sm()
            .muted();
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64解码() {
        assert_eq!(b64_decode("aGVsbG8=").unwrap(), b"hello");
        // 带换行和 url-safe 字符也要能解
        assert_eq!(b64_decode("aGVs\nbG8").unwrap(), b"hello");
        assert_eq!(b64_decode("-_8=").unwrap(), vec![0xfb, 0xff]);
        assert!(b64_decode("a$b").is_err());
    }

    #[test]
    fn 提示词转义() {
        assert_eq!(esc("一只\"猫\"\n下一行"), "一只\\\"猫\\\"\\n下一行");
        assert_eq!(esc("反斜杠\\"), "反斜杠\\\\");
    }

    #[test]
    fn url编码() {
        assert_eq!(urlencode("a b/中"), "a%20b%2F%E4%B8%AD");
        assert_eq!(urlencode("ok-1_2.3~"), "ok-1_2.3~");
    }

    #[test]
    fn 默认工作流占位符齐全() {
        assert!(DEFAULT_WORKFLOW.contains("%PROMPT%"));
        assert!(DEFAULT_WORKFLOW.contains("%WIDTH%"));
        assert!(DEFAULT_WORKFLOW.contains("%HEIGHT%"));
        // 替换后必须是合法 JSON
        let filled = DEFAULT_WORKFLOW
            .replace("%PROMPT%", "a cat")
            .replace("%WIDTH%", "512")
            .replace("%HEIGHT%", "512");
        let v: Value = serde_json::from_str(&filled).unwrap();
        assert_eq!(v["6"]["inputs"]["text"], "a cat");
        assert_eq!(v["5"]["inputs"]["width"], 512);
    }
}
