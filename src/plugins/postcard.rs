//! 旅行明信片：随机挑一个地点，让 AI 画一张"角色到此一游"的明信片。
//!
//! 复用 `draw` 的两条生图链路：
//! - API：OpenAI 兼容 `POST {base}/images/generations`
//! - ComfyUI：提交工作流，轮询 `/history`
//!
//! 默认关闭；在插件页打开后，发 `/明信片` 或 `/明信片 圣托里尼` 触发。

use super::draw::{DEFAULT_WORKFLOW, gen_by_api, gen_by_comfy};
use super::*;
use cpui::Ui;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

const DEFAULT_PLACES: &str = r#"[
  {"name":"圣托里尼","region":"希腊","hint":"whitewashed houses, blue domes, aegean sea, narrow alley"},
  {"name":"青岛小鱼山","region":"青岛","hint":"red roofs, coastal city, sea view, summer"},
  {"name":"京都伏见稻荷","region":"京都","hint":"thousand torii gates, stone path, forest"},
  {"name":"镰仓高校前","region":"镰仓","hint":"seaside railway crossing, summer, blue sky"},
  {"name":"维克黑沙滩","region":"冰岛","hint":"black sand beach, basalt columns, atlantic waves"},
  {"name":"望江楼公园","region":"成都","hint":"bamboo forest, ancient tower, river bank"},
  {"name":"厦门沙坡尾","region":"厦门","hint":"old fishing harbor, boats, sunset"},
  {"name":"蒙马特高地","region":"巴黎","hint":"cobblestone street, cafe, white church"},
  {"name":"下北泽","region":"东京","hint":"small vintage shops, narrow street, afternoon light"},
  {"name":"洱海才村","region":"大理","hint":"lake shore, mountains, quiet village"}
]"#;

const DEFAULT_CHARACTER: &str =
    "1girl, short black hair, canvas tote bag, holding a small camera, casual outfit";
const DEFAULT_STYLE: &str = "anime illustration, travel postcard, soft sunlight, scenic background";

/// 明信片款式池，和 postcard-frame/frame.py 的 STYLES 一一对应。
/// 加款时两边一起改；这里只用于让文案模型挑款和校验返回值。
const STYLES: &[(&str, &str, &str)] = &[
    ("cream", "经典奶油纸", "warm,classic"),
    ("cream-ivory", "冷调象牙纸", "cool,clean"),
    ("cream-sepia", "旧相册", "warm,retro,desert"),
    ("cream-blush", "淡粉信纸", "garden,sakura,soft"),
    ("ba", "蔚蓝档案蓝", "cool,city,sea"),
    ("ba-navy", "深海蓝", "night,cool,city"),
    ("ba-mint", "薄荷青", "fresh,sea,snow"),
    ("airmail", "复古航空信", "retro,travel"),
    ("airmail-olive", "军绿航空信", "forest,mountain,retro"),
    ("airmail-crimson", "暗红航空信", "desert,warm,retro"),
    ("polaroid", "拍立得", "warm,daily"),
    ("polaroid-cool", "冷调拍立得", "cool,sea,snow"),
    ("polaroid-dusk", "暮色拍立得", "sunset,night,garden"),
    ("kraft", "手账牛皮纸", "warm,market,retro"),
    ("kraft-coffee", "深棕票根", "ancient,desert"),
    ("kraft-sage", "灰绿手账", "forest,mountain,garden"),
    ("minimal", "极简画廊", "clean,sea"),
    ("minimal-slate", "冷灰画廊", "cool,city,snow"),
    ("minimal-sand", "沙色画廊", "warm,desert"),
    ("minimal-charcoal", "炭黑画廊", "night,modern,mono"),
];


#[derive(Clone, Deserialize)]
pub(super) struct Place {
    pub(super) name: String,
    #[serde(default)]
    pub(super) region: String,
    #[serde(default)]
    pub(super) hint: String,
}

/// 只记生成成功，不把开始执行当作成功。群消息的送达由传输层负责。
#[derive(Clone, Default)]
pub(super) struct Daily(std::sync::Arc<std::sync::Mutex<DailyState>>);

#[derive(Default)]
struct DailyState {
    day: i64,
    done: bool,
    running: bool,
    attempts: u8,
    retry_at: Option<std::time::Instant>,
}

impl Daily {
    pub(super) fn blocked(&self, day: i64) -> bool {
        self.0
            .lock()
            .map(|s| {
                s.running
                    || (s.day == day
                        && (s.done
                            || s.attempts >= 3
                            || s.retry_at.is_some_and(|t| t > std::time::Instant::now())))
            })
            .unwrap_or(true)
    }

    pub(super) fn schedule(&self, day: i64, path: std::path::PathBuf, task: Out) -> Option<Out> {
        let Out::Task { label, job } = task else {
            return None;
        };
        let mut state = self.0.lock().ok()?;
        if state.running {
            return None;
        }
        if day != state.day {
            let saved = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| s.trim().parse::<i64>().ok());
            *state = DailyState {
                day,
                done: saved == Some(day),
                ..Default::default()
            };
        }
        if state.done
            || state.attempts >= 3
            || state
                .retry_at
                .is_some_and(|t| t > std::time::Instant::now())
        {
            return None;
        }
        state.running = true;
        state.attempts += 1;
        let shared = self.clone();
        Some(Out::Task {
            label,
            job: Box::new(move || {
                let result = job();
                if result.is_ok() {
                    if let Err(e) = crate::util::write_file_sync(path, day.to_string()) {
                        eprintln!("保存明信片日期失败: {e}");
                    }
                }
                if let Ok(mut state) = shared.0.lock() {
                    state.running = false;
                    state.done = result.is_ok();
                    state.retry_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
                }
                result
            }),
        })
    }
}

#[derive(Clone)]
pub struct Postcard {
    enabled: bool,
    cfg: Cfg,
    daily: Daily,
}

impl Default for Postcard {
    fn default() -> Self {
        Self {
            // 默认不启用：在插件页手动打开，或改 plugins.json
            enabled: false,
            cfg: Cfg::default(),
            daily: Daily::default(),
        }
    }
}

static POSTCARD_FIELDS: &[Field] = &[
    select(
        "backend",
        "绘图后端",
        "API 走在线接口；ComfyUI 走本机工作流",
        "API",
        &["API", "ComfyUI"],
    ),
    url(
        "api_base",
        "API 地址",
        "OpenAI 兼容的 /v1 地址",
        "https://api.siliconflow.cn/v1",
    ),
    secret("api_key", "API Key", "只存在本机 data/postcard.json"),
    text("api_model", "API 模型", "", "black-forest-labs/FLUX.1-schnell"),
    select(
        "size",
        "明信片尺寸",
        "竖版更像明信片；ComfyUI 用工作流里的宽高",
        "1024x1536",
        &["1024x1536", "1024x1024", "768x1024", "1024x768"],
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
    text("who", "角色名", "只用于文案", "小满"),
    multi(
        "character",
        "角色提示词",
        "决定画出来的角色长什么样；可以换成你的 OC",
        DEFAULT_CHARACTER,
        4,
    ),
    text("style", "画面风格", "", DEFAULT_STYLE),
    boolean(
        "cmd_enabled",
        "启用 /明信片 命令",
        "关闭后 /明信片 不再触发；每日自动寄仍由「每日自动寄」单独控制",
        true,
    ),
    boolean(
        "ref_enabled",
        "使用景点参考图",
        "优先读本地缓存；有参考图时走图生图，人物尺度和落脚点更稳",
        true,
    ),
    boolean(
        "ref_fetch",
        "缺图时抓 Wikimedia",
        "运行时在线抓取；性能差或无代理的机器建议关闭，只读本地缓存",
        true,
    ),
    text(
        "ref_dir",
        "参考图缓存目录",
        "留空 = data/ref-images；缓存图 + 同名 .json 授权信息",
        "",
    ),
    text(
        "char_ref",
        "角色参考图",
        "三视图或立绘的绝对路径；API 模式下会和景点图一起作为多图参考",
        "",
    ),
    boolean(
        "pack",
        "装进明信片",
        "出图后用 frame.py 包成正面 + 背面两张卡再发",
        true,
    ),
    text(
        "frame_py",
        "frame.py 路径",
        "本机 postcard-frame/frame.py 的绝对路径；留空则不包装",
        "",
    ),
    text("python", "Python 命令", "能跑 Pillow 的 python", "python"),
    text(
        "card_style",
        "明信片款式",
        "auto = 让文案模型按地点挑；也可填某个 style id",
        "auto",
    ),
    text(
        "out_dir",
        "卡片输出目录",
        "留空 = data/postcard-cards/<日期-时间>",
        "",
    ),
    text(
        "llm_base",
        "文案模型地址",
        "OpenAI 兼容 /v1；留空则用模板文案",
        "",
    ),
    secret(
        "llm_key",
        "文案模型 Key",
        "只存在本机 data/postcard.json；有 Key 才会写正文和挑款",
    ),
    text("llm_model", "文案模型名", "能输出 JSON 的对话模型", "deepseek-chat"),
    multi(
        "places",
        "地点池（JSON）",
        "name / region / hint；留空则用内置地点",
        DEFAULT_PLACES,
        10,
    ),
    boolean(
        "daily",
        "每天自动寄",
        "到点自动往群号寄一张；关闭则只能手动 /明信片",
        false,
    ),
    text(
        "daily_time",
        "每天发送时间",
        "HH:MM（24 小时制），同一分钟只发一次",
        "20:00",
    ),
    text(
        "daily_group",
        "发送群号",
        "只发这个群；填 0 关闭自动发送",
        "0",
    ),
    text(
        "caption",
        "文案模板",
        "可用 {who} {place} {region}",
        "{who}从{place}寄来的明信片。",
    ),
];

static POSTCARD_CMDS: &[Cmd] = &[Cmd {
    name: "明信片",
    aliases: &["postcard", "旅行"],
    usage: "/明信片 [地点]",
    desc: "随机地点寄一张 AI 明信片（API / ComfyUI）",
    cooldown: 90,
}];

fn cfg_or(cfg: &Cfg, key: &str, def: &str) -> String {
    let v = cfg.s(key).trim();
    if v.is_empty() { def.to_string() } else { v.to_string() }
}

fn default_places() -> Vec<Place> {
    serde_json::from_str(DEFAULT_PLACES).unwrap_or_default()
}

fn pick_place(list: &[Place]) -> Place {
    let n = list.len();
    if n == 0 {
        return default_places().into_iter().next().unwrap_or(Place {
            name: "某个地方".into(),
            region: String::new(),
            hint: String::new(),
        });
    }
    // 同一天里按调用顺序轮换，避免每次都落在列表第一项；跨天起始点也会变化。
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as usize)
        .unwrap_or(0);
    let day = secs / 86_400;
    let step = SEQ.fetch_add(1, Ordering::Relaxed);
    list[(day.wrapping_add(step)) % n].clone()
}

/// 北京时间：从 1970 起的天数、当天第几分钟。
/// 不引 chrono：项目里日期一直这么手算，和 social.rs 保持一致。
pub(super) fn beijing_day_minute() -> (i64, i64) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        + 8 * 3600;
    (secs.div_euclid(86400), secs.rem_euclid(86400) / 60)
}

/// "8:05" / "08:05" → 485；不合法返回 None。
/// 中文输入法容易打出全角冒号/数字，先统一成半角。
pub(super) fn parse_hm(s: &str) -> Option<i64> {
    let s: String = s
        .chars()
        .map(|c| match c {
            '：' => ':',
            '０'..='９' => char::from_u32('0' as u32 + (c as u32 - '０' as u32)).unwrap_or(c),
            c => c,
        })
        .collect();
    let (h, m) = s.trim().split_once(':')?;
    let h: i64 = h.trim().parse().ok()?;
    let m: i64 = m.trim().parse().ok()?;
    if !(0..24).contains(&h) || !(0..60).contains(&m) {
        return None;
    }
    Some(h * 60 + m)
}

/// 没有视觉模型时，用地点 hint 先做一层“动作导演”：
/// 至少别让每张图都站桩，动作要尽量贴着场景里真实存在的物体。
fn pick_action(place: &Place) -> &'static str {
    let h = place.hint.to_ascii_lowercase();
    if h.contains("railing") || h.contains("bridge") {
        "full body, leaning on the railing, looking at the view"
    } else if h.contains("step") || h.contains("stair") || h.contains("temple") {
        "full body, standing on the steps, looking back over the shoulder"
    } else if h.contains("beach") || h.contains("sand") || h.contains("coast") {
        "full body, walking on the beach, looking back over the shoulder"
    } else if h.contains("canal") || h.contains("street") || h.contains("alley") {
        "full body, walking along the path, looking back over the shoulder"
    } else if h.contains("mountain") || h.contains("peak") || h.contains("view") {
        "full body, standing at the viewpoint, looking into the distance"
    } else {
        "full body, walking slowly, looking back over the shoulder"
    }
}

/// 本地景点参考图：`data/ref-images/<slug>.jpg` + 同名 `.json` 授权信息。
struct RefImage {
    path: String,
    credit: String,
}

const WIKIMEDIA_API: &str = "https://commons.wikimedia.org/w/api.php";
const WIKIMEDIA_UA: &str = "RustQQ-postcard/0.2.8 (local postcard cache)";

fn ref_dir(cfg: &Cfg) -> std::path::PathBuf {
    let s = cfg.s("ref_dir").trim();
    if s.is_empty() {
        crate::util::app_dir().join("data").join("ref-images")
    } else {
        std::path::PathBuf::from(s)
    }
}

/// 角色参考图：三视图/立绘。相对路径按 data/ 解析。
fn character_ref(cfg: &Cfg) -> Option<String> {
    let s = cfg.s("char_ref").trim();
    if s.is_empty() {
        return None;
    }
    let p = std::path::PathBuf::from(s);
    let p = if p.is_absolute() {
        p
    } else {
        crate::util::app_dir().join("data").join(p)
    };
    if p.is_file() {
        Some(p.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else if c.is_whitespace() || matches!(c, '·' | '，' | '。' | '、' | '/' | '\\') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        "place".to_string()
    } else {
        out.chars().take(60).collect()
    }
}

fn cached_ref(dir: &std::path::Path, slug: &str) -> Option<RefImage> {
    for ext in ["jpg", "jpeg", "png", "webp"] {
        let path = dir.join(format!("{slug}.{ext}"));
        if path.is_file() {
            let credit = std::fs::read_to_string(dir.join(format!("{slug}.json")))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.get("credit").and_then(Value::as_str).map(str::to_string))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Wikimedia Commons".to_string());
            return Some(RefImage {
                path: path.to_string_lossy().into_owned(),
                credit,
            });
        }
    }
    None
}

/// 优先本地缓存；没有缓存且允许抓取时，去 Wikimedia Commons 找一张。
fn reference_for(cfg: &Cfg, place: &Place) -> (Option<RefImage>, Option<String>) {
    if !cfg.b("ref_enabled") {
        return (None, None);
    }
    let dir = ref_dir(cfg);
    let slug = slugify(&place.name);
    if let Some(r) = cached_ref(&dir, &slug) {
        return (Some(r), None);
    }
    if !cfg.b("ref_fetch") {
        return (None, Some(format!("本地没有「{}」的参考图", place.name)));
    }
    match fetch_wikimedia(place, &dir, &slug) {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(format!("Wikimedia 抓图失败：{e}"))),
    }
}

fn fetch_wikimedia(
    place: &Place,
    dir: &std::path::Path,
    slug: &str,
) -> Result<RefImage, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建参考图目录失败: {e}"))?;
    let mut terms = vec![place.name.clone()];
    if !place.region.trim().is_empty() {
        terms.push(place.region.trim().to_string());
    }
    if !place.hint.trim().is_empty() {
        terms.push(place.hint.trim().to_string());
    }
    // 只要位图，避免搜到 SVG 地图/图标。
    let query = format!("{} filetype:bitmap", terms.join(" "));
    let url = format!(
        "{WIKIMEDIA_API}?action=query&format=json&generator=search&gsrsearch={}&gsrnamespace=6&gsrlimit=12&prop=imageinfo&iiprop=url%7Csize%7Cmime%7Cextmetadata&iiurlwidth=1600",
        url_encode(&query)
    );
    let (body, _) = super::net::get_bytes(
        &url,
        30,
        8,
        &[
            ("Accept", "application/json"),
            ("User-Agent", WIKIMEDIA_UA),
        ],
    )?;
    let v: Value =
        serde_json::from_slice(&body).map_err(|e| format!("Wikimedia 返回不是 JSON：{e}"))?;
    let pages = v
        .pointer("/query/pages")
        .and_then(Value::as_object)
        .ok_or_else(|| "Wikimedia 没有返回候选图".to_string())?;

    let mut best: Option<(f64, String, String, String, String, String)> = None;
    for page in pages.values() {
        let Some(ii) = page.pointer("/imageinfo/0") else {
            continue;
        };
        let w = ii.get("width").and_then(Value::as_u64).unwrap_or(0);
        let h = ii.get("height").and_then(Value::as_u64).unwrap_or(0);
        let mime = ii.get("mime").and_then(Value::as_str).unwrap_or("");
        let title = page.get("title").and_then(Value::as_str).unwrap_or("");
        let dl = ii
            .get("thumburl")
            .and_then(Value::as_str)
            .or_else(|| ii.get("url").and_then(Value::as_str))
            .unwrap_or("");
        if !mime.starts_with("image/") || mime.contains("svg") || w < 1000 || h < 700 || dl.is_empty()
        {
            continue;
        }
        let lower = title.to_ascii_lowercase();
        if ["map", "locator", "logo", "icon", "flag", "coat of arms", "diagram", "chart", "plan"]
            .iter()
            .any(|bad| lower.contains(bad))
        {
            continue;
        }
        let ext = ii.get("extmetadata").cloned().unwrap_or(Value::Null);
        let license = meta_text(&ext, "LicenseShortName");
        if !license_ok(&license) {
            continue;
        }
        let ratio = w as f64 / h as f64;
        if !(0.6..=2.4).contains(&ratio) {
            continue;
        }
        // 优先普通横构图和较高分辨率。
        let score = w.min(2000) as f64 + if (1.25..=1.8).contains(&ratio) { 600.0 } else { 0.0 };
        let author = meta_text(&ext, "Artist");
        let source = ii
            .get("descriptionurl")
            .and_then(Value::as_str)
            .unwrap_or("https://commons.wikimedia.org/")
            .to_string();
        if best.as_ref().is_none_or(|(s, ..)| score > *s) {
            best = Some((score, dl.to_string(), title.to_string(), license, author, source));
        }
    }

    let (_, dl, title, license, author, source) =
        best.ok_or_else(|| "没有找到许可合适、尺寸够大的图".to_string())?;
    let (img, ct) = super::net::get_bytes(&dl, 60, 20, &[("User-Agent", WIKIMEDIA_UA)])?;
    if img.is_empty() {
        return Err("下载的参考图是空的".into());
    }
    let ext = if ct.contains("png") {
        "png"
    } else if ct.contains("webp") {
        "webp"
    } else {
        "jpg"
    };
    let path = dir.join(format!("{slug}.{ext}"));
    std::fs::write(&path, &img).map_err(|e| format!("写参考图失败: {e}"))?;
    let credit = if author.trim().is_empty() {
        format!("{license} / Wikimedia Commons")
    } else {
        format!("{} / {} / Wikimedia Commons", author.trim(), license.trim())
    };
    let meta = json!({
        "title": title,
        "credit": credit,
        "author": author,
        "license": license,
        "source": source,
        "download": dl,
    });
    std::fs::write(
        dir.join(format!("{slug}.json")),
        serde_json::to_vec_pretty(&meta).map_err(|e| format!("写授权信息失败: {e}"))?,
    )
    .map_err(|e| format!("写授权信息失败: {e}"))?;
    Ok(RefImage {
        path: path.to_string_lossy().into_owned(),
        credit,
    })
}

fn meta_text(ext: &Value, key: &str) -> String {
    let raw = ext
        .pointer(&format!("/{key}/value"))
        .and_then(Value::as_str)
        .unwrap_or("");
    strip_html(raw)
}

fn strip_html(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

fn license_ok(short: &str) -> bool {
    let l = short.to_ascii_lowercase();
    if l.contains("noncommercial") || l.contains(" nc") || l.contains("-nc") || l.contains("fair use")
    {
        return false;
    }
    l.contains("cc0")
        || l.contains("public domain")
        || l.contains("cc by")
        || l.contains("cc-by")
        || l.contains("pd-")
        || l.contains("pdm")
}

fn url_encode(s: &str) -> String {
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

fn build_prompt(cfg: &Cfg, place: &Place, has_ref: bool, has_char: bool) -> String {
    let who = cfg_or(cfg, "character", DEFAULT_CHARACTER);
    let style = cfg_or(cfg, "style", DEFAULT_STYLE);
    let mut spot = place.name.clone();
    if !place.region.trim().is_empty() {
        spot.push_str("，");
        spot.push_str(place.region.trim());
    }
    let mut parts = vec![
        style,
        who,
        pick_action(place).to_string(),
        format!("in {spot}"),
    ];
    if !place.hint.trim().is_empty() {
        parts.push(place.hint.trim().to_string());
    }
    if has_ref {
        // 参考图是真实景点照片：背景要锁死，人物只做“入景”，不能像贴纸一样浮在路上。
        parts.push(
            "use the scenery reference photo as the locked background: keep the same buildings, doorways, steps, road, horizon, perspective and camera angle; \
             place the character standing on the actual ground plane with both feet touching it, natural contact shadow; \
             character scale must match doors and steps, do not paste the character flat on the road, do not move or redraw the background"
                .into(),
        );
    }
    if has_char {
        // 三视图只取正面；不要把侧面/背面、文字和水印带进画面。
        parts.push(
            "the character reference image is a design sheet: use only the front-view full-body figure; \
             keep exactly her face, eye color, hair color and hairstyle, hat, cape, dress, stockings, ribbons, star accessories and lantern; \
             keep the same anime art style and body proportions; do not copy the sheet layout, side or back views, text, border or watermark"
                .into(),
        );
    }
    parts.push("scenic background, natural lighting, travel postcard, no text, no watermark".into());
    parts.join(", ")
}

fn build_caption(cfg: &Cfg, place: &Place) -> String {
    let tpl = cfg_or(cfg, "caption", "{who}从{place}寄来的明信片。");
    fill_tpl(&tpl, &cfg_or(cfg, "who", "小满"), place)
}

fn fill_tpl(tpl: &str, who: &str, place: &Place) -> String {
    tpl.replace("{who}", who)
        .replace("{place}", &place.name)
        .replace("{region}", place.region.trim())
}

/// 1970 起的天数 → (年, 月, 日)。不引 chrono，和 `beijing_day_minute` 配套。
fn ymd(day: i64) -> (i64, u32, u32) {
    let z = day + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// 卡片上的日期，和 frame.py 的 `--date` 同格式：2026.12.13
pub(super) fn today_str() -> String {
    let (day, _) = beijing_day_minute();
    let (y, m, d) = ymd(day);
    format!("{y}.{m:02}.{d:02}")
}

/// 给文案模型的系统提示：写背面的字，并顺手挑一款明信片。
fn card_system() -> String {
    let mut s = String::from(
        "你在扮演一个正在旅行的角色，给朋友手写一张明信片。\n\
         只输出一行 JSON：{\"text\":\"...\",\"style\":\"...\"}，不要解释、不要代码块。\n\
         - text：第一人称，30~45 个汉字；写这个地点里具体看到的一件小事或一点小情绪，\
         不要空泛抒情，不要写“这是一张明信片”“祝你天天开心”这类套话。\n\
         - style：从下面 20 款里挑一款最配这个地点气质的，只填 id：\n",
    );
    for (id, name, tags) in STYLES {
        s.push_str(&format!("- {id}（{name}）：{tags}\n"));
    }
    s
}

fn style_exists(id: &str) -> bool {
    STYLES.iter().any(|(k, _, _)| *k == id)
}

/// 从模型回包里抠 `{"text":...,"style":...}`；款式不合法就当没挑。
fn parse_card_reply(raw: &str) -> Option<(String, Option<String>)> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    let v: Value = serde_json::from_str(&raw[start..=end]).ok()?;
    let text = v.get("text")?.as_str()?.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let style = v
        .get("style")
        .and_then(|s| s.as_str())
        .map(str::trim)
        .filter(|s| style_exists(s))
        .map(str::to_string);
    Some((text, style))
}

/// 文案相关的配置拍平成一份，方便搬进后台线程。
struct TextCfg {
    base: String,
    key: String,
    model: String,
    who: String,
    tpl: String,
}

impl TextCfg {
    fn write(&self, place: &Place, date: &str) -> (String, Option<String>) {
        if !self.key.trim().is_empty() && !self.base.trim().is_empty() {
            let mut spot = place.name.clone();
            if !place.region.trim().is_empty() {
                spot.push('，');
                spot.push_str(place.region.trim());
            }
            let user = format!(
                "地点：{spot}\n画面提示：{}\n日期：{date}\n角色：{}",
                place.hint.trim(),
                self.who
            );
            if let Ok(raw) = crate::llm::ask_simple(
                self.base.trim(),
                self.key.trim(),
                self.model.trim(),
                &card_system(),
                &user,
            ) {
                if let Some((text, style)) = parse_card_reply(&raw) {
                    return (text, style);
                }
            }
        }
        (fill_tpl(&self.tpl, &self.who, place), None)
    }
}

/// 调本机 frame.py 把照片包成明信片，返回（正面, 背面）路径。
fn pack_card(
    py: &str,
    frame_py: &str,
    photo: &str,
    place: &str,
    date: &str,
    text: &str,
    who: &str,
    style: &str,
    outdir: &str,
) -> Result<(String, String), String> {
    let mut cmd = std::process::Command::new(py);
    cmd.arg(frame_py)
        .arg("--photo")
        .arg(photo)
        .arg("--place")
        .arg(place)
        .arg("--date")
        .arg(date)
        .arg("--text")
        .arg(text)
        .arg("--sign")
        .arg(who)
        .arg("--outdir")
        .arg(outdir);
    if style.is_empty() {
        cmd.arg("--auto");
    } else {
        cmd.arg("--style").arg(style);
    }
    quiet(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("起不了 Python（{py}）：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "frame.py 失败（{:?}）：{}",
            out.status.code(),
            err.chars().take(300).collect::<String>()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .ok_or_else(|| "frame.py 没有输出 JSON".to_string())?;
    let v: Value = serde_json::from_str(line.trim())
        .map_err(|e| format!("解析 frame.py 输出失败：{e}"))?;
    let dir = v
        .get("dir")
        .and_then(|d| d.as_str())
        .ok_or_else(|| "frame.py 输出里没有 dir".to_string())?;
    let front = format!("{dir}\\card-front.png");
    let back = format!("{dir}\\card-back.png");
    if !std::path::Path::new(&front).exists() || !std::path::Path::new(&back).exists() {
        return Err(format!("卡片文件没生成：{dir}"));
    }
    Ok((front, back))
}

#[cfg(windows)]
fn quiet(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    // 别在调 Python 时弹黑框
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn quiet(_cmd: &mut std::process::Command) {}


pub(super) struct CardOut {
    pub(super) images: Vec<String>,
    pub(super) text: String,
    /// 参考图作者/许可；发群时单独补一行，避免压到背面正文。
    pub(super) credit: String,
    pub(super) packed: bool,
}

impl Postcard {
    /// 从 `data/postcard.json` 读一份已经补齐默认值的配置副本。
    /// 假期插件借它复用同一套出图 / 包装 / 文案设置。
    pub(super) fn configured() -> Postcard {
        let mut p = Postcard::default();
        if let Some(v) = super::load_data("postcard") {
            p.load(&v);
        }
        let fields = p.fields();
        p.cfg_mut().ensure(fields);
        p
    }

    pub(super) fn places(&self) -> Vec<Place> {
        serde_json::from_str(self.cfg.s("places")).unwrap_or_else(|_| default_places())
    }

    /// 出图 + 写卡面文案 + 可选包装，返回图片路径和卡面正文。
    /// 手动命令、每日自动寄、假期插件共用。
    pub(super) fn render(&self, place: &Place) -> Result<CardOut, String> {
        let (reference, ref_warning) = reference_for(&self.cfg, place);
        let char_ref = character_ref(&self.cfg);
        let prompt = build_prompt(
            &self.cfg,
            place,
            reference.is_some(),
            char_ref.is_some(),
        );
        let backend = cfg_or(&self.cfg, "backend", "API");
        let api_base = self.cfg.s("api_base").to_string();
        let api_key = self.cfg.s("api_key").to_string();
        let api_model = self.cfg.s("api_model").to_string();
        let size = cfg_or(&self.cfg, "size", "1024x1536");
        let comfy = self.cfg.s("comfy_url").to_string();
        let wf = self.cfg.s("workflow").to_string();

        let pack = self.cfg.b("pack");
        let frame_py = self.cfg.s("frame_py").trim().to_string();
        let py = cfg_or(&self.cfg, "python", "python");
        let card_style = cfg_or(&self.cfg, "card_style", "auto");
        let out_base = self.cfg.s("out_dir").trim().to_string();
        let who = cfg_or(&self.cfg, "who", "小满");
        let tcfg = TextCfg {
            base: self.cfg.s("llm_base").trim().to_string(),
            key: self.cfg.s("llm_key").trim().to_string(),
            model: cfg_or(&self.cfg, "llm_model", "deepseek-chat"),
            who: who.clone(),
            tpl: cfg_or(&self.cfg, "caption", "{who}从{place}寄来的明信片。"),
        };
        let spot = {
            let mut s = place.name.clone();
            if !place.region.trim().is_empty() {
                s.push('，');
                s.push_str(place.region.trim());
            }
            s
        };
        let ref_path = reference.as_ref().map(|r| r.path.as_str());
        let mut references = Vec::new();
        if let Some(r) = reference.as_ref() {
            references.push(r.path.clone());
        }
        if let Some(c) = char_ref.as_ref() {
            references.push(c.clone());
        }
        let credit = reference
            .as_ref()
            .map(|r| r.credit.trim().to_string())
            .unwrap_or_default();
        let warning = ref_warning
            .map(|w| format!("\n\n（{w}，已按文字生成）"))
            .unwrap_or_default();

        let path = if backend == "ComfyUI" {
            gen_by_comfy(&comfy, &wf, &size, &prompt, ref_path)?
        } else {
            gen_by_api(&api_base, &api_key, &api_model, &size, &prompt, &references)?
        };
        let date = today_str();
        let (text, llm_style) = tcfg.write(place, &date);
        let text = format!("{text}{warning}");

        if pack && !frame_py.is_empty() {
            let style = if card_style == "auto" {
                llm_style.unwrap_or_default()
            } else {
                card_style.clone()
            };
            let outdir = if out_base.is_empty() {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                crate::util::app_dir()
                    .join("data")
                    .join("postcard-cards")
                    .join(format!("{}-{stamp}", date.replace('.', "")))
                    .to_string_lossy()
                    .into_owned()
            } else {
                out_base.clone()
            };
            match pack_card(&py, &frame_py, &path, &spot, &date, &text, &who, &style, &outdir) {
                Ok((front, back)) => {
                    return Ok(CardOut {
                        images: vec![front, back],
                        text,
                        credit: credit.clone(),
                        packed: true,
                    });
                }
                Err(e) => {
                    let short: String = e.chars().take(140).collect();
                    return Ok(CardOut {
                        images: vec![path],
                        text: format!("{text}\n\n（明信片包装失败：{short}）"),
                        credit: credit.clone(),
                        packed: false,
                    });
                }
            }
        }

        Ok(CardOut {
            images: vec![path],
            text,
            credit,
            packed: false,
        })
    }

    /// 把“要画哪、画完发什么”包成一个后台任务。手动命令和每日自动寄共用。
    fn build_task(&self, place: &Place) -> Out {
        let p = self.clone();
        let place = place.clone();
        let backend = cfg_or(&self.cfg, "backend", "API");
        Out::Task {
            label: format!("明信片·{backend}"),
            job: Box::new(move || -> Result<Out, String> {
                let c = p.render(&place)?;
                let mut segs: Vec<Segment> = c.images.into_iter().map(Segment::Image).collect();
                if c.packed {
                    if !c.credit.trim().is_empty() {
                        segs.push(Segment::Text(format!("图源：{}", c.credit.trim())));
                    }
                } else {
                    let mut text = c.text;
                    if !c.credit.trim().is_empty() {
                        text.push_str(&format!("\n\n图源：{}", c.credit.trim()));
                    }
                    segs.push(Segment::Text(text));
                }
                Ok(Out::Msg(segs))
            }),
        }
    }
}

impl Plugin for Postcard {
    fn id(&self) -> &'static str {
        "postcard"
    }
    fn name(&self) -> &'static str {
        "旅行明信片"
    }
    fn version(&self) -> &'static str {
        "0.2.0"
    }
    fn desc(&self) -> &'static str {
        "随机地点寄一张 AI 明信片：出图后包成正反面两张卡，支持 API 或本机 ComfyUI"
    }
    fn mark(&self) -> &'static str {
        "邮"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn default_enabled(&self) -> bool {
        false
    }
    fn commands(&self) -> &'static [Cmd] {
        POSTCARD_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        POSTCARD_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        if !self.cfg.b("cmd_enabled") {
            return vec![Out::text(
                "明信片命令已关闭；可在插件设置里打开「启用 /明信片 命令」。",
            )];
        }
        let asked = args.trim();
        let place = if asked.is_empty() {
            let list: Vec<Place> =
                serde_json::from_str(self.cfg.s("places")).unwrap_or_else(|_| default_places());
            pick_place(&list)
        } else {
            Place {
                name: asked.to_string(),
                region: String::new(),
                hint: String::new(),
            }
        };

        let prompt = build_prompt(&self.cfg, &place, false, false);
        if prompt.chars().count() > 1200 {
            return vec![Out::text("提示词太长了，地点短一点再试")];
        }
        let backend_label = cfg_or(&self.cfg, "backend", "API");
        let tail = if self.cfg.b("pack") && !self.cfg.s("frame_py").trim().is_empty() {
            "出图后包装成正反面两张卡发这里。"
        } else {
            "出图后直接发这里。"
        };
        vec![
            Out::text(format!(
                "正在从「{}」寄一张明信片…\n后端：{}，{tail}",
                place.name, backend_label
            )),
            self.build_task(&place),
        ]
    }

    fn on_tick(&mut self) -> Vec<(i64, Out)> {
        if !self.cfg.b("daily") {
            return vec![];
        }
        let group: i64 = self.cfg.s("daily_group").trim().parse().unwrap_or(0);
        if group <= 0 {
            return vec![];
        }
        let Some(target) = parse_hm(self.cfg.s("daily_time")) else {
            return vec![];
        };
        let (day, minute) = beijing_day_minute();
        if minute < target || self.daily.blocked(day) {
            return vec![];
        }

        let list: Vec<Place> =
            serde_json::from_str(self.cfg.s("places")).unwrap_or_else(|_| default_places());
        let place = pick_place(&list);
        let path = crate::util::app_dir().join("data/postcard-last-day.txt");
        self.daily
            .schedule(day, path, self.build_task(&place))
            .map(|out| vec![(group, out)])
            .unwrap_or_default()
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        let b = self.cfg.s("backend").to_string();
        if b == "ComfyUI" {
            ui.text("ComfyUI 模式：先把本机 ComfyUI 跑起来，工作流里的 checkpoint / LoRA 名要跟机器上一致。")
                .text_sm()
                .muted();
        } else {
            ui.text("API 模式：任何 OpenAI 兼容的 /images/generations 都能用；Key 只存在本机 data/postcard.json。")
                .text_sm()
                .muted();
        }
        ui.text("地点池改「places」那段 JSON；留空就用内置的 10 个地点。")
            .text_sm()
            .muted();
        ui.text("「装进明信片」打开后要填 frame.py 路径；正文和款式由「文案模型」写，留空则用模板 + 按地点自动选款。")
            .text_sm()
            .muted();
        ui.text("每天自动寄：打开「每天自动寄」，填 HH:MM 和群号；到点只发一次。")
            .text_sm()
            .muted();
        ui.text("默认关闭。打开后发 /明信片，或 /明信片 圣托里尼 指定地点。")
            .text_sm()
            .muted();
    }

    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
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
    fn 地点池是合法json() {
        let list: Vec<Place> = serde_json::from_str(DEFAULT_PLACES).unwrap();
        assert!(list.len() >= 8);
        assert!(list.iter().any(|p| p.name == "圣托里尼"));
    }

    #[test]
    fn daily_retries_and_survives_restart() {
        let path = std::env::temp_dir().join(format!(
            "rustqq-day-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let daily = Daily::default();
        let task = |success| Out::Task {
            label: String::new(),
            job: Box::new(move || {
                if success {
                    Ok(Out::text("ok"))
                } else {
                    Err("failed".into())
                }
            }),
        };
        let Some(Out::Task { job, .. }) = daily.schedule(10, path.clone(), task(false)) else {
            panic!()
        };
        assert!(daily.schedule(10, path.clone(), task(true)).is_none());
        assert!(job().is_err());
        assert!(!path.exists());
        assert!(daily.schedule(10, path.clone(), task(true)).is_none());
        daily.0.lock().unwrap().retry_at = None;
        let Some(Out::Task { job, .. }) = daily.schedule(10, path.clone(), task(true)) else {
            panic!()
        };
        assert!(job().is_ok());
        assert!(
            Daily::default()
                .schedule(10, path.clone(), task(true))
                .is_none()
        );
        assert!(daily.schedule(11, path.clone(), task(true)).is_some());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn 默认不启用() {
        assert!(!Postcard::default().enabled());
    }

    #[test]
    fn 每天自动寄默认关闭() {
        let mut p = Postcard::default();
        p.cfg.ensure(POSTCARD_FIELDS);
        assert!(!p.cfg.b("daily"));
        assert_eq!(p.cfg.s("daily_time"), "20:00");
        assert_eq!(p.cfg.s("daily_group"), "0");
    }

    #[test]
    fn 每日时间解析支持全角() {
        assert_eq!(parse_hm("20:00"), Some(1200));
        assert_eq!(parse_hm("8:05"), Some(485));
        assert_eq!(parse_hm("０８：３０"), Some(510));
        assert_eq!(parse_hm("24:00"), None);
        assert_eq!(parse_hm("20:60"), None);
        assert_eq!(parse_hm(""), None);
    }

    #[test]
    fn 小巷动作不是站桩() {
        let p = Place {
            name: "圣托里尼".into(),
            region: "希腊".into(),
            hint: "whitewashed houses, narrow alley".into(),
        };
        assert!(pick_action(&p).contains("walking"));
    }

    #[test]
    fn 提示词包含地点和角色() {
        let mut cfg = Cfg::default();
        cfg.ensure(POSTCARD_FIELDS);
        let p = Place {
            name: "圣托里尼".into(),
            region: "希腊".into(),
            hint: "blue domes".into(),
        };
        let prompt = build_prompt(&cfg, &p, false, false);
        assert!(prompt.contains("圣托里尼"));
        assert!(prompt.contains("blue domes"));
        assert!(prompt.contains("short black hair"));
    }

    #[test]
    fn 文案模板占位符() {
        let mut cfg = Cfg::default();
        cfg.ensure(POSTCARD_FIELDS);
        let p = Place {
            name: "京都".into(),
            region: "日本".into(),
            hint: String::new(),
        };
        let c = build_caption(&cfg, &p);
        assert!(c.contains("京都"));
        assert!(c.contains("小满"));
    }

    #[test]
    fn 日期换算对得上() {
        // 2026-12-13 = 距 1970-01-01 的天数
        assert_eq!(ymd(20_800), (2026, 12, 13));
        assert_eq!(ymd(0), (1970, 1, 1));
    }

    #[test]
    fn 款式池和界面一致() {
        assert_eq!(STYLES.len(), 20);
        assert!(style_exists("minimal-charcoal"));
        assert!(!style_exists("nope"));
    }

    #[test]
    fn 能解模型回包() {
        let (t, s) = parse_card_reply(r#"```json
{"text":"巷口的香料味还没散，风一吹就想起你。","style":"kraft"}
```"#)
        .unwrap();
        assert_eq!(t, "巷口的香料味还没散，风一吹就想起你。");
        assert_eq!(s.as_deref(), Some("kraft"));
        // 款式拼错就当没挑，正文照用
        let (t2, s2) = parse_card_reply(r#"{"text":"今天很热。","style":"creamm"}"#).unwrap();
        assert_eq!(t2, "今天很热。");
        assert!(s2.is_none());
    }

    #[test]
    fn 明信片命令默认开启() {
        let mut cfg = Cfg::default();
        cfg.ensure(POSTCARD_FIELDS);
        assert!(cfg.b("cmd_enabled"));
    }

    #[test]
    fn 有参考图时提示词锁背景() {
        let mut cfg = Cfg::default();
        cfg.ensure(POSTCARD_FIELDS);
        let p = Place {
            name: "圣托里尼".into(),
            region: "希腊".into(),
            hint: "blue domes".into(),
        };
        let prompt = build_prompt(&cfg, &p, true, false);
        assert!(prompt.contains("locked background"));
        assert!(prompt.contains("feet touching"));
    }

    #[test]
    fn 有角色参考图时提示词锁角色() {
        let cfg = Cfg::default();
        let p = Place {
            name: "圣托里尼".into(),
            region: "希腊".into(),
            hint: "blue domes".into(),
        };
        let prompt = build_prompt(&cfg, &p, true, true);
        assert!(prompt.contains("character reference image"));
        assert!(prompt.contains("front-view full-body"));
        assert!(prompt.contains("do not copy the sheet layout"));
    }

    #[test]
    #[ignore = "会读真实 data/postcard.json 并调 Synthorai"]
    fn 真实配置能出参考图明信片() {
        let old = std::env::var_os("RUSTQQ_HOME");
        unsafe { std::env::set_var("RUSTQQ_HOME", r"C:\Users\Administrator\RustQQ") };
        let p = Postcard::configured();
        let place = Place {
            name: "圣托里尼".into(),
            region: "希腊".into(),
            hint: "whitewashed houses, blue domes, aegean sea".into(),
        };
        let card = p.render(&place).expect("真实渲染失败");
        assert!(!card.images.is_empty());
        assert!(card.credit.to_lowercase().contains("bing") || card.credit.contains("Wikimedia"));
        match old {
            Some(h) => unsafe { std::env::set_var("RUSTQQ_HOME", h) },
            None => unsafe { std::env::remove_var("RUSTQQ_HOME") },
        }
    }
}
