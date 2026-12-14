//! 大模型调用（OpenAI 兼容 `POST {base}/chat/completions`）。
//!
//! 人格提示词在这里作为 **system message** 发送；历史轮次按 user/assistant 交替，
//! 当前这句作为最后一条 user；回复取 `choices[0].message.content`。
//! 请求跑在独立线程里，结果用 mpsc 交回 UI。

use cpui::Waker;
use std::sync::mpsc::Sender;

/// 一次对话请求。
pub struct Request {
    /// 接口地址，如 https://api.openai.com/v1
    pub base: String,
    /// 大模型 API Key
    pub key: String,
    /// 模型名
    pub model: String,
    /// 人格提示词（system）
    pub system: String,
    /// 历史轮次：(是否用户发言, 文本)，按时间先后。空 = 单轮
    pub history: Vec<(bool, String)>,
    /// 用户消息（user）
    pub user: String,
    /// 这条消息带的本地图片（引用里翻出来的也算），按 OpenAI 多模态格式附在 user 上
    pub images: Vec<String>,
    /// 回复显示名（人格名 / "翻译" 等）
    pub label: String,
    /// 回给哪个会话
    pub mtype: &'static str,
    pub id: i64,
}

/// 回传给 UI 的结果。
pub enum LlmEvent {
    Reply {
        mtype: &'static str,
        id: i64,
        text: String,
        label: String,
    },
    Error {
        mtype: &'static str,
        id: i64,
        error: String,
    },
}

/// 同步的一次性文本调用：给插件后台任务用（没有历史、没有配图、不经过 UI）。
pub fn ask_simple(
    base: &str,
    key: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String, String> {
    ask(&Request {
        base: base.to_string(),
        key: key.to_string(),
        model: model.to_string(),
        system: system.to_string(),
        history: Vec::new(),
        user: user.to_string(),
        images: Vec::new(),
        label: "明信片".into(),
        mtype: "group",
        id: 0,
    })
}

/// 起一个线程发请求；结果送回 `tx` 并唤醒 UI。
pub fn spawn(req: Request, tx: Sender<LlmEvent>, waker: Waker) {
    std::thread::spawn(move || {
        let ev = match ask(&req) {
            Ok(text) => LlmEvent::Reply {
                mtype: req.mtype,
                id: req.id,
                text,
                label: req.label,
            },
            Err(error) => LlmEvent::Error {
                mtype: req.mtype,
                id: req.id,
                error,
            },
        };
        let _ = tx.send(ev);
        waker.wake();
    });
}

/// 拼出 `{base}/chat/completions`。
///
/// 很多人会把文档里的**完整端点**直接贴进「接口地址」（`.../v1/chat/completions`），
/// 再拼一次就变成 `.../chat/completions/chat/completions`，服务端一律 404。
/// 这里容错地剥掉用户多写的尾巴，只认到 `/v1`、`/v1beta/openai` 这一层。
fn endpoint(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    format!("{}/chat/completions", base.trim_end_matches('/'))
}

fn ask(req: &Request) -> Result<String, String> {
    let url = endpoint(&req.base);
    let body = serde_json::json!({
        "model": req.model,
        "messages": build_messages(req),
    });
    // 目标是境外接口时（Gemini / OpenAI），直连基本必超时——把系统代理接过来。
    let host = url
        .split("//")
        .nth(1)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string();
    let mut builder = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(90));
    if let Some(proxy) = crate::util::proxy_for(&host) {
        match ureq::Proxy::new(&proxy) {
            Ok(p) => builder = builder.proxy(p),
            Err(e) => return Err(format!("系统代理地址无效（{proxy}）：{e}")),
        }
    }
    let agent = builder.build();
    let resp = agent
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Authorization", &format!("Bearer {}", req.key))
        .send_string(&body.to_string());
    match resp {
        Ok(r) => {
            let text = r.into_string().map_err(|e| format!("读取回包失败: {e}"))?;
            parse_reply(&text)
        }
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            Err(format!("HTTP {code}：{}", short(&text)))
        }
        Err(e) => Err(format!("请求失败: {e}")),
    }
}

/// system → 历史轮次 → 当前 user。抽出来单独测，不用真发请求。
fn build_messages(req: &Request) -> serde_json::Value {
    let mut arr = Vec::with_capacity(req.history.len() + 2);
    arr.push(serde_json::json!({ "role": "system", "content": req.system }));
    for (is_user, text) in &req.history {
        arr.push(serde_json::json!({
            "role": if *is_user { "user" } else { "assistant" },
            "content": text,
        }));
    }
    arr.push(user_message(&req.user, &req.images));
    serde_json::Value::Array(arr)
}

/// 当前这句 user：没有图就是纯字符串（和以前一模一样），有图才升成多模态数组。
fn user_message(text: &str, images: &[String]) -> serde_json::Value {
    let parts: Vec<serde_json::Value> = images.iter().filter_map(|p| image_part(p)).collect();
    if parts.is_empty() {
        return serde_json::json!({ "role": "user", "content": text });
    }
    let mut content = vec![serde_json::json!({ "type": "text", "text": text })];
    content.extend(parts);
    serde_json::json!({ "role": "user", "content": content })
}

/// 本地图片 → `{"type":"image_url", ...}`。读不了 / 编码失败就跳过这张，不影响文字照发。
fn image_part(path: &str) -> Option<serde_json::Value> {
    let url = data_url(path)?;
    Some(serde_json::json!({
        "type": "image_url",
        "image_url": { "url": url },
    }))
}

/// 图片转 data URI。统一缩到长边 1280 再压 JPEG：
/// QQ 收到的原图动辄四五 MB，原样 base64 会把一轮对话顶到几万 token。
fn data_url(path: &str) -> Option<String> {
    const MAX_SIDE: u32 = 1280;
    let img = image::open(path).ok()?;
    let (w, h) = (img.width(), img.height());
    let img = if w.max(h) > MAX_SIDE {
        let scale = MAX_SIDE as f32 / w.max(h) as f32;
        img.resize(
            ((w as f32 * scale) as u32).max(1),
            ((h as f32 * scale) as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    let mut buf = Vec::new();
    img.to_rgb8()
        .write_to(
            &mut std::io::Cursor::new(&mut buf),
            image::ImageFormat::Jpeg,
        )
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", base64(&buf)))
}

/// 标准 base64（带 `=` 补齐）。只为发图用，不引第三方 crate。
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn parse_reply(body: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("回包不是合法 JSON: {e}"))?;
    v.pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("回包里没有 content：{}", short(body)))
}

fn short(s: &str) -> String {
    let mut out: String = s.chars().take(180).collect();
    if s.chars().count() > 180 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(history: Vec<(bool, String)>) -> Request {
        Request {
            base: "http://127.0.0.1:1".into(),
            key: "k".into(),
            model: "m".into(),
            system: "人设".into(),
            history,
            user: "在吗".into(),
            images: Vec::new(),
            label: "大肥鱼".into(),
            mtype: "private",
            id: 1,
        }
    }

    #[test]
    fn no_history_is_system_plus_user() {
        let m = build_messages(&req(vec![]));
        let arr = m.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["role"], "system");
        assert_eq!(arr[1]["role"], "user");
        assert_eq!(arr[1]["content"], "在吗");
    }

    #[test]
    fn history_keeps_order_and_role() {
        let m = build_messages(&req(vec![
            (true, "早上好".into()),
            (false, "早上好呀".into()),
            (true, "今天几号".into()),
            (false, "12 月 3 号".into()),
        ]));
        let arr = m.as_array().unwrap();
        assert_eq!(arr.len(), 6);
        assert_eq!(arr[1]["role"], "user");
        assert_eq!(arr[2]["role"], "assistant");
        assert_eq!(arr[5]["role"], "user");
        assert_eq!(arr[5]["content"], "在吗");
    }

    #[test]
    fn 没有图时用户消息还是纯字符串() {
        let m = user_message("在吗", &[]);
        assert_eq!(m["content"], "在吗");
        // 图路径读不了也不该把整条消息变成数组
        let m = user_message("在吗", &["Z:\\不存在\\x.png".into()]);
        assert_eq!(m["content"], "在吗");
    }

    #[test]
    fn base64_补齐规则() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn 图片能转成data_uri并缩放() {
        let path = std::env::temp_dir().join("rustqq_llm_vision_test.png");
        let big = image::RgbImage::from_fn(2000, 1000, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        big.save(&path).unwrap();
        let url = data_url(path.to_str().unwrap()).expect("data uri");
        let b64 = url.strip_prefix("data:image/jpeg;base64,").expect("前缀");
        assert!(b64.len() > 100);
        let bytes = jpeg_bytes(b64);
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.width().max(decoded.height()), 1280);
        let _ = std::fs::remove_file(path);
    }

    /// 测试里只用来校验 data URI 解回来还是张能读的图（够用即可，不做完整校验）。
    fn jpeg_bytes(b64: &str) -> Vec<u8> {
        let table: Vec<u8> =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".to_vec();
        let mut out = Vec::with_capacity(b64.len() / 4 * 3);
        let mut acc = 0u32;
        let mut bits = 0u32;
        for c in b64.bytes() {
            if c == b'=' {
                break;
            }
            let Some(v) = table.iter().position(|t| *t == c) else {
                continue;
            };
            acc = (acc << 6) | v as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
        out
    }

    #[test]
    fn 接口地址多写完整端点也能拼对() {
        assert_eq!(
            endpoint("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            endpoint("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/chat/completions"
        );
        // 用户把文档里的完整端点整条贴进来（Gemini 常见填法）
        assert_eq!(
            endpoint("https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            endpoint("  https://x.test/v1/chat/completions/  "),
            "https://x.test/v1/chat/completions"
        );
    }
}
