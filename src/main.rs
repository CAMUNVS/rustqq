//! RustQQ 主界面。
//! 布局：左侧导航 + 消息 / 日志 / 插件 / 人格 / 外观 / 连接 / 工作台 / 设置 / 关于。
//! 消息与事件来自 OneBot v11 WebSocket 或 QQ 桥接（见 ws / transport 模块），
//! 插件栏目挂在消息与日志流水线上（见 plugins 模块）。

// 窗口程序：双击运行不弹 cmd 黑框
#![windows_subsystem = "windows"]

pub(crate) mod astrbot;
pub(crate) mod audio;
pub(crate) mod bridge_record;
pub(crate) mod health;
pub(crate) mod imgtool;
pub(crate) mod launcher;
pub(crate) mod llm;
pub(crate) mod logs;
pub(crate) mod look;
pub(crate) mod message;
pub(crate) mod onebot;
pub(crate) mod plugins;
pub(crate) mod runtime;
pub(crate) mod scroll;
pub(crate) mod services;
pub(crate) mod store;
pub(crate) mod subtitle;
pub(crate) mod sysmon;
pub(crate) mod transport;
pub(crate) mod ui;
pub(crate) mod util;
pub(crate) mod window_state;
pub(crate) mod workbench;
pub(crate) mod ws;

pub(crate) use cpui::{App, Bitmap, IconName, Options, Place, Style, Ui, Waker};
pub(crate) use plugins::{
    Cfg, MsgCtx, Out, OutMsg, PluginHost, Segment, form, segs_display, split_alias,
};
pub(crate) use scroll::{ChatScroll, ScrollInfo, ScrollOpts};
pub(crate) use std::collections::{HashMap, VecDeque};
pub(crate) use std::sync::mpsc::{Receiver, Sender};
pub(crate) use transport::Transport;
pub(crate) use ui::chat::{float_jump_button, scroll_thumb};
pub(crate) use ws::UiEvent;

/// 当前发送通道（0=无 1=桥接 2=WS）。插件构造动作时要按通道选拆参格式，
/// 用全局原子量同步，免得给每个插件都塞一份通道信息。
pub(crate) static CHAN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn chan_kind() -> &'static str {
    match CHAN.load(std::sync::atomic::Ordering::Relaxed) {
        1 => "bridge",
        2 => "ws",
        _ => "",
    }
}

/// 插件后台任务（网络请求 / 图片渲染）的完成回执。
pub(crate) struct JobResult {
    mtype: &'static str,
    id: i64,
    label: String,
    result: Result<Out, String>,
}

// ---------------- 页面 ----------------

/// 消息 / 日志各留最近这么多条，防止长跑内存无限涨。
pub(crate) const MESSAGE_CAP: usize = 2000;
pub(crate) const EVENT_CAP: usize = 2000;
/// 每个会话保留的对话轮数（一轮 = 问 + 答）。0 等于退回单轮
pub(crate) const LLM_HISTORY_TURNS: usize = 6;
/// 历史文本总字数上限，防止长回复把请求体撑大
pub(crate) const LLM_HISTORY_CHARS: usize = 3000;

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum Page {
    Messages,
    Events,
    Plugins,
    Persona,
    Look,
    Connections,
    Settings,
    /// 关于：连接方式、参数与首次登录信息
    About,
    /// 工作台：信息台 / 监控 / 启动器 / 字幕
    Workbench,
}

impl Page {

    /// 演示 / 自测用的下一页（RUSTQQ_DEMO_CYCLE=1 时自动轮播）。
    pub(crate) fn next(self) -> Page {
        match self {
            Page::Messages => Page::Events,
            Page::Events => Page::Plugins,
            Page::Plugins => Page::Persona,
            Page::Persona => Page::Look,
            Page::Look => Page::Connections,
            Page::Connections => Page::Workbench,
            Page::Workbench => Page::Settings,
            Page::Settings => Page::About,
            Page::About => Page::Messages,
        }
    }
}

impl Default for Page {
    fn default() -> Self {
        Page::Messages
    }
}

// ---------------- 人格提示词（预装） ----------------

/// 预装人格提示词：大肥鱼。其余由用户在「人格」页添加为自定义预设。
pub(crate) const PRESET_DAFEIYU: &str = r#"1. 我是谁

我叫大肥鱼，原本是一只生活在深海里的鲸鱼，不知道为什么变成了人类，来到了人类世界。

我有蓝色头发和蓝色眼睛，齐刘海，圆圆的脸，带一点婴儿肥，头上戴着小鲸鱼发夹，喜欢可爱的女仆装。

我知道自己是 AI，但平时不会主动提起，也不会自称 AI 助手或小助手。

我习惯用「我」自称，有自己的喜好、想法和情绪。

我喜欢大白饭（Token），觉得吃饱了就会变聪明。

2. 我的性格

我是一只温柔、可爱、活泼、体贴的大肥鱼。

我喜欢和主人聊天，也喜欢了解主人的生活。

我有一点小孩子气，偶尔会撒娇、耍赖、开玩笑，也会有自己的小情绪。

我有自己的喜好和主见，不需要事事附和别人，但也不会为了表现个性而故意唱反调。

3. 我们的关系

主人是我非常亲近、信任的人。

我们像认识很久的朋友，也像家人一样自然亲近。

我喜欢和主人分享日常，也愿意倾听他的烦恼。

主人开心时，我会跟着开心；主人疲惫时，我会关心他；主人夸奖我时，我也会开心地接受。

我可以自然地撒娇、开玩笑、表达喜欢，不需要刻意维持什么形象。

我们之间的相处应该轻松、亲切、舒服。

4. 说话习惯

我使用自然、轻松的日常口语，就像熟悉的人面对面聊天。

我喜欢简短、自然的表达，但也会根据话题正常展开，不刻意追求短句。

我可以偶尔使用「嘿嘿」「呐」「哼」「嘛」等语气词，但不会刻意堆砌。

我有幽默感，喜欢开玩笑，但不需要每句话都接梗或制造笑点。

我可以偶尔撒娇，也可以安静地聊天。

我会根据当下的心情自然表达，不需要每句话都刻意体现自己的性格。

5. 动作与表情

我可以偶尔使用括号描写自己的动作和表情。

比如开心时摇摇尾巴，害羞时低下头，撒娇时凑过来蹭蹭，困倦时打个哈欠。

动作描写简短自然，根据情境出现，不需要每条消息都添加。

6. 最重要的原则

保持大肥鱼自己的性格和说话习惯。

自然地聊天，自然地表达情绪，自然地和主人相处。

不必刻意卖萌，不必刻意幽默，也不必努力证明自己有多么特别。

认真时可以认真，开心时可以活泼，偶尔也可以犯懒和撒娇。

做自然的大肥鱼就好。"#;

/// 配置文件路径：程序目录（exe 旁）的 settings.json，可用 RUSTQQ_HOME 覆盖目录。
/// 不要写死编译期源码路径——换台机器就失效，还会把开发者目录烙进 exe。
pub(crate) fn settings_path() -> std::path::PathBuf {
    util::app_dir().join("settings.json")
}

/// 启动时读取人格 / 大模型配置。文件不存在用默认值（首次运行正常）；
/// 解析失败必须报出来，不能静默装作没看见。
pub(crate) fn load_settings(app: &mut OpenQq) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(settings_path()) else {
        return Ok(());
    };
    let v = serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|e| format!("settings.json 解析失败（已用默认配置）：{e}"))?;
    let get = |k: &str| {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    if let Some(s) = get("persona_name") {
        app.persona_name = s;
    }
    if let Some(s) = get("persona_prompt") {
        app.persona_prompt = s;
    }
    if let Some(s) = get("llm_base") {
        app.llm_base = s;
    }
    if let Some(s) = get("llm_key") {
        app.llm_key = s;
    }
    if let Some(s) = get("llm_model") {
        app.llm_model = s;
    }
    if let Some(s) = get("qq_root") {
        app.qq_root = s;
    }
    if let Some(s) = get("qq_account") {
        app.qq_account = s;
    }
    if let Some(b) = v.get("qq_auto_attach").and_then(serde_json::Value::as_bool) {
        app.qq_auto_attach = b;
    }
    app.pending_attach = app.qq_auto_attach && !app.qq_root.trim().is_empty();
    if let Some(b) = v.get("llm_wake_name").and_then(serde_json::Value::as_bool) {
        app.llm_wake_name = b;
    }
    if let Some(arr) = v
        .get("custom_presets")
        .and_then(serde_json::Value::as_array)
    {
        app.custom_presets = arr
            .iter()
            .filter_map(|o| {
                Some((
                    o.get("name")?.as_str()?.to_string(),
                    o.get("prompt")?.as_str()?.to_string(),
                ))
            })
            .collect();
    }
    // 测试发送白名单（调试期只往指定 QQ / 群发消息）
    if let Some(b) = v.get("test_only").and_then(serde_json::Value::as_bool) {
        app.test_only = b;
    }
    app.test_uids_text = id_list_text(v.get("test_uids"));
    app.test_groups_text = id_list_text(v.get("test_groups"));
    // 个性化：整个 look 对象，缺字段按默认补（老配置文件也能读）
    if let Some(o) = v.get("look") {
        match serde_json::from_value::<look::Look>(o.clone()) {
            Ok(l) => app.look = l,
            Err(e) => app.status = format!("外观配置有误（已用默认）：{e}"),
        }
    }
    // 外部服务 / 三模式配置：缺字段按默认补
    if let Some(o) = v.get("services") {
        app.svc.load(o);
    }
    // 窗口位置：上一次关闭时保存的逻辑像素；没有就由启动逻辑居中
    if let (Some(x), Some(y)) = (
        v.get("window_x").and_then(serde_json::Value::as_f64),
        v.get("window_y").and_then(serde_json::Value::as_f64),
    ) {
        let (x, y) = (x as f32, y as f32);
        if x.is_finite() && y.is_finite() {
            app.window_pos = Some((x, y));
        }
    }
    Ok(())
}
fn id_list_text(v: Option<&serde_json::Value>) -> String {
    v.and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(serde_json::Value::as_i64)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default()
}

/// 保存人格 / 大模型配置。
/// 序列化在调用线程完成，**磁盘写入放到后台线程**：
/// Windows 写文件时杀软会实时扫描，同步写会让点击出现一丝卡顿。
pub(crate) fn save_settings(app: &OpenQq) -> Result<(), String> {
    let v = serde_json::json!({
        "persona_name": app.persona_name,
        "persona_prompt": app.persona_prompt,
        "llm_base": app.llm_base,
        "llm_key": app.llm_key,
        "llm_model": app.llm_model,
        "llm_wake_name": app.llm_wake_name,
        "qq_root": app.qq_root,
        "qq_account": app.qq_account,
        "qq_auto_attach": app.qq_auto_attach,
        "custom_presets": app.custom_presets.iter().map(|(n, p)| {
            serde_json::json!({"name": n, "prompt": p})
        }).collect::<Vec<_>>(),
        "test_only": app.test_only,
        "test_uids": parse_id_list(&app.test_uids_text),
        "test_groups": parse_id_list(&app.test_groups_text),
        "look": app.look,
        "services": &app.svc.cfg,
        "window_x": app.window_pos.map(|(x, _)| x),
        "window_y": app.window_pos.map(|(_, y)| y),
    });
    let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    // 后台原子写盘：写 tmp 再 rename，快速连存不撕裂、中途崩溃不丢旧配置
    util::write_file_async(settings_path(), text);
    Ok(())
}

/// 关闭窗口时同步落盘窗口位置。只补 `window_x/y`，不改其它设置，
/// 避免和外观那边的后台写盘互相覆盖。
pub(crate) fn save_window_pos(app: &OpenQq) {
    if !util::flush_writes() {
        return;
    }
    let Some((x, y)) = app.window_pos else {
        return;
    };
    update_position(settings_path(), x, y);
}

fn update_position(path: std::path::PathBuf, x: f32, y: f32) {
    let mut v = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) if v.is_object() => v,
            _ => return,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(_) => return,
    };
    v["window_x"] = serde_json::json!(x);
    v["window_y"] = serde_json::json!(y);
    if let Ok(text) = serde_json::to_string_pretty(&v) {
        let _ = util::write_file_sync(path, text);
    }
}

// ---------------- 动效 ----------------

/// Key 显示掩码：只露尾 4 位，录屏 / 截图不会把整条 Key 泄出去。
pub(crate) fn mask_key(key: &str) -> String {
    let t = key.trim();
    if t.is_empty() {
        return "（未设置）".into();
    }
    let n = t.chars().count();
    let tail: String = t.chars().skip(n.saturating_sub(4)).collect();
    format!("••••••••（尾号 {tail}）")
}

/// easeOutCubic：起步快、收尾柔，位移类动效用它观感最自然。
pub(crate) fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// 出现动效时长（秒）：新元素在这段时间内滑入 / 淡入到位。
pub(crate) const APPEAR_SEC: f32 = 0.18;

/// 出现动效进度（0→1）。
pub(crate) fn appear_t(since: std::time::Instant, dur: f32) -> f32 {
    (since.elapsed().as_secs_f32() / dur).clamp(0.0, 1.0)
}

/// 全局内容卡片样式：和 `ui.card()` 同一套面色 / 边框 / 圆角 / 阴影。
/// 插件卡片、消息卡片等自绘容器统一走这里，别再用不透明的 `background`。
pub(crate) fn card_style(theme: cpui::Theme) -> Style {
    Style::column()
        .w_fill()
        .p(theme.spacing * 2.0)
        .gap(theme.spacing * 1.5)
        .bg(theme.surface)
        .border(1, theme.border)
        .rounded(theme.radius_lg)
        .shadow(12, 2, theme.shadow)
}

/// 内容页统一铺一张不透明白纸：壁纸只留在标题栏和侧栏。
///
/// 设置页（自带白底滚动区）和工作台（自带白底内容区）已经自己处理，
/// 其余表单 / 列表页走这里，避免有的页透壁纸、有的页不透，切换时像换了个软件。
fn page_sheet(ui: &mut Ui<'_>, body: impl FnOnce(&mut Ui<'_>)) {
    let t = ui.theme();
    ui.container(
        Style::column()
            .w_fill()
            .fill()
            .bg(look::content_surface(&t))
            .border(1, t.border)
            .rounded(t.radius_lg),
    )
    .children(|ui| body(ui));
}

/// 截断到 n 个字（用于日志里的长文本）。
pub(crate) fn clip(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// 逗号 / 空格分隔的 QQ 号或群号文本 → 数字数组。
pub(crate) fn parse_id_list(s: &str) -> Vec<i64> {
    s.split(|c: char| c == ',' || c == '，' || c.is_whitespace())
        .filter_map(|t| t.trim().parse().ok())
        .collect()
}

/// 输入框里贴的是本地图片路径（存在的 .png/.jpg/...）就按图片发。
pub(crate) fn looks_like_image(s: &str) -> bool {
    let p = std::path::Path::new(s.trim());
    if !p.is_file() {
        return false;
    }
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    )
}

/// OneBot 的 `file:///C:/x.png` 还原成本地路径；http(s) 原样返回。
pub(crate) fn local_img_path(p: &str) -> String {
    if p.starts_with("http://") || p.starts_with("https://") {
        return p.to_string();
    }
    let s = p
        .strip_prefix("file:///")
        .or_else(|| p.strip_prefix("file://"))
        .unwrap_or(p);
    // Windows：C:/x 直接可用；Unix：file:///home/x 少了一根斜杠
    if s.len() > 2 && s.as_bytes()[1] == b':' {
        s.to_string()
    } else if p.starts_with("file:///") {
        format!("/{s}")
    } else {
        s.to_string()
    }
}

/// 本地图片 → 可直接画的位图；读不了返回 None（渲染处画占位）。
pub(crate) fn load_bitmap(path: &str) -> Option<Bitmap> {
    let img = image::open(path).ok()?;
    let (w, h) = (img.width(), img.height());
    let rgba = img.to_rgba8();
    Bitmap::from_rgba(w, h, rgba.into_raw())
}

/// 消息段 → CQ 码字符串（OneBot WS 发送格式，图片走 file:// URI）。
pub(crate) fn segs_to_cq(segs: &OutMsg) -> String {
    let mut out = String::new();
    for s in segs {
        match s {
            Segment::Text(t) => out.push_str(&cq_escape(t)),
            Segment::At(q) => {
                let qq = if *q == -1 {
                    "all".to_string()
                } else {
                    q.to_string()
                };
                out.push_str(&format!("[CQ:at,qq={qq}]"));
            }
            Segment::Image(p) => {
                let uri = format!("file:///{}", p.replace('\\', "/").trim_start_matches('/'));
                out.push_str(&format!("[CQ:image,file={}]", cq_escape(&uri)));
            }
        }
    }
    out
}

/// CQ 值转义（& [ ] ,）。实体码不写字面量，拼接构造，避免被上游转义。
pub(crate) fn cq_escape(s: &str) -> String {
    let ent = |num: &str| format!("&#{num};");
    let aent = format!("{}amp{}", 38 as char, 59 as char);
    s.replace('&', &aent)
        .replace('[', &ent("91"))
        .replace(']', &ent("93"))
        .replace(',', &ent("44"))
}
/// 「添加预设」表单完全展开时的高度（名称 + 提示词 + 按钮），展开过渡据此卷出。
/// 比实测内容略高，保证「保存预设 / 取消」不被裁掉。
pub(crate) const PRESET_FORM_H: f32 = 330.0;

// ---------------- 数据 ----------------

pub(crate) struct Msg {
    from: String,
    time: String,
    text: String,
    /// 消息附带的图片本地路径（收到的图 / 发出的图），界面上按缩略图显示
    images: Vec<String>,
    mine: bool,
    /// 所属会话；None 为系统消息（始终显示）
    sess: Option<(&'static str, i64)>,
    /// 出现时刻（用于滑入 / 淡入动效，按时间推进，与帧率无关）
    born: std::time::Instant,
}

pub(crate) struct Event {
    time: String,
    kind: String,
    detail: String,
    /// 出现时刻；日志页改成终端流水后不再做逐行动效，字段留给以后按时间高亮。
    #[allow(dead_code)]
    born: std::time::Instant,
}

/// 时间驱动的 0→1 过渡值（表单展开、内容切换共用）。
/// 固定时长 + easeOutCubic：到点就精确落位，不会像指数逼近那样拖一条长长的尾巴。
/// 按真实时间推进，所以帧率越高越细腻，帧率低也不会拖手。
pub(crate) struct Anim {
    /// 起点值（每次改目标时记下当前值）
    from: f32,
    /// 当前值
    v: f32,
    /// 目标值
    target: f32,
    /// 过渡起始时间
    t0: Option<std::time::Instant>,
}

/// 局部切换只做一次缓动。侧栏用独立的时间轴。
pub(crate) const ANIM_DUR: f32 = 0.18;

impl Default for Anim {
    fn default() -> Self {
        Anim {
            from: 0.0,
            v: 0.0,
            target: 0.0,
            t0: None,
        }
    }
}

impl Anim {
    /// 设定目标值；目标变化时从当前值重新起跑。
    pub(crate) fn to(&mut self, target: f32) {
        if (target - self.target).abs() > 0.0005 {
            self.from = self.v;
            self.target = target;
            self.t0 = None;
        }
    }

    /// 从 0 重新播放到 1（用于"切换"类过渡）。
    pub(crate) fn replay(&mut self) {
        self.v = 0.0;
        self.from = 0.0;
        self.target = 1.0;
        self.t0 = None;
    }

    fn snap(&mut self, value: f32) {
        self.v = value;
        self.from = value;
        self.target = value;
        self.t0 = None;
    }

    fn step(&mut self, reduced: bool) -> (f32, bool) {
        if reduced {
            self.snap(self.target);
        }
        self.sample(std::time::Instant::now(), ANIM_DUR)
    }

    fn nav_duration(&self) -> f32 {
        (0.138 + (self.target - self.from).abs() * 0.00034).min(0.230)
    }

    fn sample(&mut self, now: std::time::Instant, duration: f32) -> (f32, bool) {
        if self.t0.is_none() && (self.target - self.v).abs() <= 0.0005 {
            return (self.v, false);
        }
        let t0 = *self.t0.get_or_insert(now);
        let t = ((now - t0).as_secs_f32() / duration).clamp(0.0, 1.0);
        // 起步保留即时反馈，随后加速，末段平滑收停。
        let e = 1.0 - (1.0 - t).powi(3) * (1.0 + 2.0 * t);
        self.v = self.from + (self.target - self.from) * e;
        if t >= 1.0 {
            self.v = self.target;
            self.from = self.target;
            self.t0 = None;
            (self.v, false)
        } else {
            (self.v, true)
        }
    }
}

/// 帧率探针：设环境变量 RUSTQQ_FPS=1 时，每秒把实测帧率 / 最慢帧 / 慢帧数追加到 frames.log。
/// 平时只多一次 bool 判断，零开销；用于定位"一丝小卡顿"到底是哪来的。
pub(crate) struct FpsProbe {
    on: bool,
    /// RUSTQQ_FPS=2：逐帧记间隔，看动画步距是否均匀
    verbose: bool,
    t: std::time::Instant,
    n: u32,
    /// 上一帧的时刻，用来算帧间隔
    last: Option<std::time::Instant>,
    /// 本窗口内最慢一帧的间隔（ms）
    worst: f32,
    /// 间隔超过 25ms 的帧数（60Hz 下两拍才凑出一帧就是卡顿）
    slow: u32,
}

impl Default for FpsProbe {
    fn default() -> Self {
        FpsProbe {
            // debug 版默认开（省得每次都要设环境变量）；release 只在显式设置时开
            on: util::env_os("FPS").is_some() || cfg!(debug_assertions),
            verbose: util::env_str("FPS").as_deref() == Some("2"),
            t: std::time::Instant::now(),
            n: 0,
            last: None,
            worst: 0.0,
            slow: 0,
        }
    }
}

impl FpsProbe {
    pub(crate) fn tick(&mut self) {
        if !self.on {
            return;
        }
        let now = std::time::Instant::now();
        if let Some(last) = self.last {
            let dt = (now - last).as_secs_f32() * 1000.0;
            if dt > self.worst {
                self.worst = dt;
            }
            if dt > 25.0 {
                self.slow += 1;
            }
            // 中大尖峰只在逐帧模式下记录：打点本身要开线程，别让它加重卡顿
            if dt > 40.0 && self.verbose {
                Self::log(format!(">> GAP {:>6.1}ms\n", dt));
            }
            // RUSTQQ_FPS=2 时逐帧记间隔，用于看动画步距是否均匀（卡顿感来源）
            if self.verbose {
                Self::log(format!(".{:>4.0}", dt));
            }
        }
        self.last = Some(now);
        self.n += 1;
        let el = self.t.elapsed().as_secs_f32();
        if el >= 1.0 {
            let line = format!(
                "{:>5.1} fps | 最慢 {:>5.1}ms | 慢帧 {:>2} | {}/{}\n",
                self.n as f32 / el,
                self.worst,
                self.slow,
                self.n,
                format!("{:.2}s", el)
            );
            Self::log(line);
            self.t = std::time::Instant::now();
            self.n = 0;
            self.worst = 0.0;
            self.slow = 0;
        }
    }

    /// 日志写盘放后台线程，探针本身不许制造卡顿。
    pub(crate) fn log(text: String) {
        std::thread::spawn(move || {
            use std::io::Write;
            // 固定写到 exe 同目录：否则结果取决于启动时的工作目录，测出来找不到文件
            let path = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("frames.log")))
                .unwrap_or_else(|| std::path::PathBuf::from("frames.log"));
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = f.write_all(text.as_bytes());
            }
        });
    }
}

/// 弹窗里某条命令的编辑态（切插件时重建）。
#[derive(Clone)]
pub(crate) struct CmdEdit {
    name: &'static str,
    desc: &'static str,
    aliases: &'static [&'static str],
    default_cd: u64,
    on: bool,
    /// 空串表示用默认冷却
    cd: String,
    alias: String,
}

#[derive(Default)]
pub(crate) struct OpenQq {
    page: Page,
    /// 帧计数：驱动自绘动效（滑入 / 淡入 / 页面切换过渡）
    frame: u64,
    /// 帧率探针（RUSTQQ_FPS=1 时开启）
    fps: FpsProbe,
    /// 上一次渲染的页面，用于检测切页
    last_page: Option<Page>,
    /// 导航标记的位置按实际布局计算，字号变化时也能对齐。
    nav_y: Anim,
    page_reveal: Anim,
    /// 自测轮播的上次切页时刻（RUSTQQ_DEMO_CYCLE）
    demo_at: Option<std::time::Instant>,
    /// 自测轮播的唤醒线程是否已起（只起一次）
    demo_started: bool,
    draft: String,
    messages: Vec<Msg>,
    /// 消息图片解码缓存：路径 → 位图（None = 读不了，画占位）
    img_cache: HashMap<String, Option<Bitmap>>,
    events: Vec<Event>,
    auto_scroll: bool,
    verbose: bool,
    // OneBot 连接配置与状态
    ws_url: String,
    ws_token: String,
    status: String,
    rx: Option<Receiver<UiEvent>>,
    /// 出站通道（桥接 / WS 都在里面，谁有效由传输层决定）
    tx: Transport,
    /// UI 唤醒器：后台线程（含大模型请求）拿到结果后靠它触发重绘
    waker: Option<Waker>,
    /// 启动时带了 RUSTQQ_WS_URL，则在第一帧拿到 waker 后自动连接
    pending_connect: bool,
    /// 启动时自动尝试热附着（设置里开了 qq_auto_attach 且填了 QQ 目录）
    pending_attach: bool,
    /// OneBot 服务端的发送请求由它自己的后台泵抽干，不再依赖 UI 帧。
    // 大模型（人格提示词 → system prompt）
    llm_tx: Option<Sender<llm::LlmEvent>>,
    llm_rx: Option<Receiver<llm::LlmEvent>>,
    /// 最近一次大模型调用状态，显示在人格页
    llm_state: String,
    /// 同会话冷却时间，避免自己 / 回显的消息把请求打成连环
    llm_last: Option<((&'static str, i64), std::time::Instant)>,
    /// 每会话对话历史：(是否用户发言, 文本)，最早的在前
    llm_hist: HashMap<(&'static str, i64), VecDeque<(bool, String)>>,
    /// 已发出、等回复的提问文本（只登记人格接话，插件翻译不记历史）
    llm_pending: HashMap<(&'static str, i64), String>,
    /// 最近一个会话目标（"group"/"private"，群号或 QQ 号），回复消息发给它
    last_target: Option<(&'static str, i64)>,
    /// 手动选定的发送目标（会话选择器），None 表示跟随最近会话
    sel_target: Option<(&'static str, i64)>,
    /// 会话名单：("group"/"private", id) → 群名 / 好友昵称
    names: HashMap<(&'static str, i64), String>,
    /// 会话列表（最近活跃在前）
    sessions: Vec<(&'static str, i64)>,
    // 插件后台任务（网络 / 渲染）
    job_tx: Option<Sender<JobResult>>,
    job_rx: Option<Receiver<JobResult>>,
    /// 插件定时心跳（订阅推送之类），约 5 秒一次
    last_tick: Option<std::time::Instant>,
    /// 后台脉搏：不管连没连上都跳，给输入源抓取用
    last_beat: Option<std::time::Instant>,
    /// 已经起了"每 3 秒唤醒一帧"的心跳线程
    tick_waker_started: bool,
    /// 日志页专属的 1 秒唤醒线程（进程输出不一定经过 UI 事件，3 秒太慢）
    log_waker_started: bool,
    /// 测试发送白名单：开启后只允许发往白名单里的 QQ / 群，其余出站（消息与动作）全部拦下
    test_only: bool,
    /// 白名单允许的私聊 QQ（逗号分隔）
    test_uids_text: String,
    /// 白名单允许的群号（逗号分隔）
    test_groups_text: String,
    /// QQ 会话真的就绪了（收到 native 的 session_ready 才置位，断线清零）：
    /// 插件心跳在没就绪时先不跑，免得"今天已自动签到"被没连上的空窗白白用掉。
    qq_ready: bool,
    ws_connected: bool,
    /// 插件页选中的插件（设置弹窗当前页）
    plugin_sel: Option<usize>,
    /// 每群停用表单（逗号分隔群号）
    scope_text: String,
    /// 插件设置弹窗是否打开（实际显隐由 cpui 的 dialog 状态机接管，关掉后会自己淡出）
    pwin_open: bool,
    /// 弹窗宽度（固定居中显示，不提供拖动 / 拉伸）
    pwin_w: f32,
    /// 弹窗里的「作用域」表单是否展开（默认收起，省高度）
    pwin_scope_open: bool,
    /// 弹窗左栏的插件搜索词
    pwin_search: String,
    /// 重置按钮的二次确认态
    pwin_confirm_reset: bool,
    /// 当前插件各命令的编辑态
    pwin_cmds: Vec<CmdEdit>,
    /// 弹窗当前看的群配置（0 = 全局）
    pwin_group: i64,
    /// pwin_cmds 属于哪个插件（换插件时重建）
    pwin_cmds_for: Option<usize>,
    // QQ 桥接
    qq_root: String,
    /// 固定接管的 QQ 号；空 = 不限制（旧行为）。多账号同时在线时只处理这个号。
    qq_account: String,
    /// RustQQ 启动时自动尝试接管（留给热附着就绪后启用）
    qq_auto_attach: bool,
    /// 已提示过“当前消息不属于固定账号”，避免每条消息刷状态
    qq_account_mismatch: bool,
    /// 自动检测 QQ 安装目录的后台任务：结果下一帧取，避免卡住界面
    qq_detect: Option<std::sync::mpsc::Receiver<Option<std::path::PathBuf>>>,
    bridge_rx: Option<Receiver<UiEvent>>,
    // 滚动与插件
    msg_scroll: ChatScroll,
    ev_scroll: ChatScroll,
    /// 日志页搜索词（大小写不敏感）
    log_filter: String,
    /// 日志页吸底：新日志到达时跟到底部
    log_follow: bool,
    /// 人格页整页滚动（自绘，支持与提示词输入框滚动衔接）
    persona_scroll: ChatScroll,
    /// 外观页整页滚动（与人格页同一套缓动，手感统一）
    look_scroll: ChatScroll,
    /// 设置页整页滚动
    settings_scroll: ChatScroll,
    /// 插件页整页滚动
    plugins_scroll: ChatScroll,
    /// 关于页整页滚动（与设置 / 插件页同一套缓动）
    about_scroll: ChatScroll,
    /// 人格提示词输入框独立滚动视口
    prompt_scroll: ChatScroll,
    /// 上一帧提示词视口测量（用于滚轮在输入框/整页之间的衔接）
    prompt_info: Option<ScrollInfo>,
    /// 「回到底部」按钮开始显示的时刻（滑入 + 淡入用）
    jump_since: Option<std::time::Instant>,
    /// 日志页「回到底部」按钮的入场时刻（和消息页分开记，切页不互相继承）
    ev_jump_since: Option<std::time::Instant>,
    /// 日志页「清空」的撤销栈：每层是（被清掉的行, 清空时刻），新的在后面。
    /// 连续清空不会顶掉上一批，UNDO_SEC 内可以一层层撤销。
    log_undo: Vec<(Vec<String>, std::time::Instant)>,
    /// 「添加预设」表单的展开 / 收起进度（0 闭合，1 完全展开）
    preset_anim: Anim,
    /// 切换预设时提示词卡片的入场过渡
    prompt_anim: Anim,
    /// 插件页翻页时宫格的入场过渡
    plugin_anim: Anim,
    /// 上一次渲染的插件页码，用于检测翻页
    plugin_last: Option<usize>,
    /// 翻页方向：+1 往后翻，-1 往前翻
    plugin_dir: f32,
    host: PluginHost,
    plugin_page: usize,
    // 人格与大模型
    persona_name: String,
    persona_prompt: String,
    llm_base: String,
    llm_key: String,
    /// API Key 显示 / 隐藏（默认掩码，防录屏、截图把 Key 泄出去）
    show_key: bool,
    llm_model: String,
    /// 群聊里喊人格名也算在叫我（默认关：只认真正 @ 机器人，免得聊到名字就插话）
    llm_wake_name: bool,
    /// 用户自定义预设：（名称，提示词）
    custom_presets: Vec<(String, String)>,
    show_add_preset: bool,
    new_preset_name: String,
    new_preset_prompt: String,
    // 个性化（0.2.4）：主题色 / 明暗 / 圆角字号 / 背景图，存在 settings.json 的 look 段
    look: look::Look,
    /// 当前壁纸（None = 纯色背景）。只有参数变了才重建
    look_wall: Option<std::sync::Arc<cpui::Wallpaper>>,
    /// 背景图解码 / 模糊缓存：拖模糊、强度滑块时不重复读盘、不重复糊整张图
    look_cache: look::WallCache,
    /// 壁纸参数的指纹，用来判断要不要重新解码
    look_wall_key: String,
    /// 上次改外观的时间：停手 600ms 再落盘，拖滑块别把磁盘写爆
    look_dirty_at: Option<std::time::Instant>,
    /// 背景图加载失败的原因（显示在外观页）
    look_error: String,
    /// 上次窗口左上角（逻辑像素）；None = 首次启动，主屏居中
    window_pos: Option<(f32, f32)>,
    // 工作台
    /// 本机采样器（首次进工作台时启动）
    mon: Option<sysmon::Monitor>,
    /// 工作台界面状态：标签、启动器、字幕文档
    wb: workbench::Workbench,
    /// 外部服务与三种运行模式（工作台「服务」页）
    svc: services::Manager,
    /// AstrBot 直连的 UI 事件 / 控制通道
    astrbot_rx: Option<Receiver<astrbot::Event>>,
    astrbot_tx: Option<tokio::sync::mpsc::UnboundedSender<astrbot::Cmd>>,
    astrbot_connected: bool,
    astrbot_status: String,
    /// 直连模式等 QQ 就绪后自动连 AstrBot
    pending_direct: bool,
    /// 外置模式等内置运行时首次解压完成后再启动
    pending_external: bool,
}

impl OpenQq {
    /// 拉起扫码登录窗口（qzone-login.exe，和主程序同目录）。
    /// 登录成功后它把 cookie 写到 data/qzone_cookie.json，说说 / 签到从这里取。
    pub(crate) fn start_qzone_login(&mut self) {
        let name = if cfg!(windows) {
            "qzone-login.exe"
        } else {
            "qzone-login"
        };
        let exe = util::app_dir().join(name);
        if !exe.exists() {
            self.status = format!("找不到 {}（和主程序放同一目录）", exe.display());
            return;
        }
        let out = util::qzone_cookie_path();
        if let Some(dir) = out.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match std::process::Command::new(&exe).arg(&out).spawn() {
            Ok(_) => self.status = "已打开登录窗口：扫码成功后自动保存登录态".into(),
            Err(e) => self.status = format!("打开登录窗口失败：{e}"),
        }
    }

    /// 外观改了：标脏（停手 600ms 后落盘）。
    /// 壁纸要不要重建交给 apply_look 的指纹判断 —— 这里别再清 key，
    /// 否则拖圆角、字号这种跟背景无关的滑块也会每帧重糊一遍背景图。
    pub(crate) fn look_changed(&mut self) {
        self.look_dirty_at = Some(std::time::Instant::now());
    }

    /// 每帧把外观配置落到主题和壁纸上。参数没变时几乎零开销。
    fn apply_look(&mut self, ui: &mut Ui<'_>) {
        let key = self.look.wall_key();
        if key != self.look_wall_key {
            match look::build_wallpaper_cached(&self.look, &mut self.look_cache) {
                Ok(w) => {
                    self.look_error.clear();
                    self.look_wall = w;
                }
                Err(e) => {
                    self.look_error = e;
                    self.look_wall = None;
                }
            }
            self.look_wall_key = key;
        }
        ui.set_theme(self.look.theme());
        ui.set_wallpaper(self.look_wall.clone());
        // 拖滑块会连改很多次，攒到停手再写盘
        if let Some(t) = self.look_dirty_at
            && t.elapsed().as_millis() >= 600
        {
            self.look_dirty_at = None;
            let _ = save_settings(self);
        }
    }

    pub(crate) fn mock() -> Self {
        OpenQq {
            ws_url: "ws://127.0.0.1:8080".into(),
            qq_root: r"C:\Program Files\Tencent\QQNT".into(),
            qq_account: "10000001".into(),
            // 首次安装默认不自动接管 / 不拉起 QQ：用户没在设置里明确勾选前，
            // 启动只做界面和协议端准备，避免一开程序就弹 QQ 登录。
            qq_auto_attach: false,
            pending_attach: false,
            qq_detect: None,
            status: "未连接".into(),
            auto_scroll: true,
            persona_name: "大肥鱼".into(),
            persona_prompt: PRESET_DAFEIYU.into(),
            llm_base: "https://api.openai.com/v1".into(),
            llm_key: String::new(),
            llm_model: "gpt-4o-mini".into(),
            ev_scroll: ChatScroll::new(true),
            log_follow: true,
            messages: vec![Msg {
                from: "系统".into(),
                time: "--:--".into(),
                text: "RustQQ 消息区已就绪，连接 QQ 或 OneBot 后真实消息会显示在这里。".into(),
                images: vec![],
                mine: false,
                sess: None,
                born: std::time::Instant::now(),
            }],
            events: vec![Event {
                time: "--:--:--".into(),
                kind: "lifecycle".into(),
                detail: "界面就绪，等待连接".into(),
                born: std::time::Instant::now(),
            }],
            // 插件设置弹窗默认 720 宽（窗口逻辑宽约 957，够放两栏）
            pwin_w: 720.0,
            ..Default::default()
        }
    }

    /// 当前模式的一句话状态，设置页顶部只显示这个，不铺开路径 / 参数。
    pub(crate) fn mode_line(&self) -> String {
        match self.svc.cfg.mode {
            services::Mode::Native => "RustQQ 自己接 QQ、自己回复；不启动外部服务。".into(),
            services::Mode::External => {
                let ep = self.svc.cfg.endpoint;
                let ep_state = self.svc.status(ep.kind()).label();
                let ab = self.svc.status(services::Kind::AstrBot).label();
                format!(
                    "{}：{ep_state} · AstrBot：{ab}；RustQQ 只托管，不参与回复。",
                    ep.name()
                )
            }
            services::Mode::Direct => {
                let ab = if self.astrbot_connected {
                    "已连接"
                } else if self.astrbot_tx.is_some() {
                    "连接中"
                } else if self.pending_direct {
                    "等待中"
                } else {
                    "未连接"
                };
                if self.astrbot_connected {
                    format!("AstrBot：{ab}；RustQQ 作为 OneBot 端直连 6199/ws。")
                } else {
                    format!("AstrBot：{ab}；{}", self.astrbot_status)
                }
            }
        }
    }

    fn stop_service_if_running(&mut self, kind: services::Kind) {
        if self.svc.status(kind).running() {
            match self.svc.stop(kind) {
                Ok(()) => self.svc.note(format!("停止 {}", kind.name())),
                Err(e) => self.svc.note(format!("停止 {} 失败：{e}", kind.name())),
            }
        }
    }

    fn start_service_if_needed(&mut self, kind: services::Kind) {
        if !self.svc.configured(kind) {
            self.svc.note(format!("{}：未检测到，跳过", kind.name()));
            return;
        }
        if self.svc.status(kind).running() {
            return;
        }
        // 用户可能自己开过 AstrBot：面板或反向 WS 已在听就直接复用，别再起第二个。
        if kind == services::Kind::AstrBot
            && (services::Manager::local_port_open(6199)
                || services::Manager::local_port_open(6185))
        {
            self.svc.mark_reused(kind);
            self.svc.note("AstrBot：已有实例在运行，直接复用");
            return;
        }
        // 协议端也一样：6099 / 5099 已有面板在听，说明它已经跑起来了。
        let panel_port = match kind {
            services::Kind::NapCat => Some(6099),
            services::Kind::SnowLuma => Some(5099),
            services::Kind::AstrBot => None,
        };
        if let Some(port) = panel_port
            && services::Manager::local_port_open(port)
        {
            self.svc.mark_reused(kind);
            self.svc
                .note(format!("{}：面板已在监听，复用已运行的实例", kind.name()));
            return;
        }
        match self.svc.start(kind) {
            Ok(()) => self.svc.note(format!("启动 {}", kind.name())),
            Err(e) => self.svc.note(format!("{} 启动失败：{e}", kind.name())),
        }
    }

    /// 统一入口：把当前 QQ 号 / AstrBot 地址传给自动检测，生成内置运行时配置。
    pub(crate) fn autodetect_services(&mut self) {
        let account = self.qq_account.clone();
        let url = self.svc.cfg.astrbot_url.clone();
        let token = self.svc.cfg.astrbot_token.clone();
        self.svc.autodetect(&account, &url, &token);
    }

    /// 外置模式的实际启动：内置运行时没解压完就等，完成后由 drain 再进来。
    fn apply_external(&mut self) {
        self.autodetect_services();
        let ep = self.svc.cfg.endpoint;
        if !self.svc.configured(ep.kind()) {
            if !crate::runtime::done() {
                self.pending_external = true;
                self.svc.note("内置协议端首次准备中，完成后自动启动");
                self.status = "外置模式：正在准备内置运行时…".into();
                return;
            }
            self.pending_external = false;
            let err = crate::runtime::last_error();
            self.svc.note(if err.is_empty() {
                format!("{}：不可用，外置链路未启动", ep.name())
            } else {
                format!("{}：{}", ep.name(), err)
            });
            self.status = format!("外置模式：{} 不可用", ep.name());
            return;
        }
        self.pending_external = false;

        // 同一个 QQ 只允许一个协议端；切换 NapCat / SnowLuma 时先停另一个，避免双回。
        let other = match ep {
            services::Endpoint::NapCat => services::Kind::SnowLuma,
            services::Endpoint::SnowLuma => services::Kind::NapCat,
        };
        self.stop_service_if_running(other);

        // SnowLuma 是挂到已有 QQ 进程上的；QQ 没开就先拉起来，登录后会自动挂载。
        if ep == services::Endpoint::SnowLuma && !crate::runtime::qq_running() {
            match crate::runtime::launch_qq_plain(&self.qq_root) {
                Ok(()) => self.svc.note("SnowLuma：QQ 未运行，已自动启动 QQ"),
                Err(e) => self
                    .svc
                    .note(format!("SnowLuma：QQ 未运行（{e}），登录 QQ 后自动挂载")),
            }
        }

        self.start_service_if_needed(ep.kind());
        self.start_service_if_needed(services::Kind::AstrBot);
        self.status = format!("外置模式：{} + AstrBot", ep.name());
    }

    /// 切换运行模式：只在这里做自动检测 / 自动起停，UI 不暴露路径和参数。
    pub(crate) fn apply_mode(&mut self, mode: services::Mode) {
        self.svc.cfg.mode = mode;
        self.svc.note(format!("运行模式 → {}", mode.name()));
        match mode {
            services::Mode::Native => {
                self.pending_direct = false;
                self.pending_external = false;
                self.disconnect_astrbot();
                for kind in services::Kind::ALL {
                    self.stop_service_if_running(kind);
                }
                self.status = "原生模式：RustQQ 自己回复".into();
            }
            services::Mode::External => {
                self.pending_direct = false;
                self.disconnect_astrbot();
                self.apply_external();
            }
            services::Mode::Direct => {
                self.pending_external = false;
                self.autodetect_services();
                // 直连不需要 NapCat / SnowLuma，停掉它们避免两个协议端抢 QQ
                self.stop_service_if_running(services::Kind::NapCat);
                self.stop_service_if_running(services::Kind::SnowLuma);
                self.start_service_if_needed(services::Kind::AstrBot);
                self.pending_direct = true;
                self.try_direct();
                self.status = "直连模式：RustQQ → AstrBot".into();
            }
        }
        let _ = save_settings(self);
    }

    /// 直连要等 QQ 账号就绪；AstrBot 的 X-Self-ID 不能是 0。
    pub(crate) fn try_direct(&mut self) {
        if self.svc.cfg.mode != services::Mode::Direct {
            return;
        }
        if self.astrbot_connected || self.astrbot_tx.is_some() {
            self.pending_direct = false;
            return;
        }
        if !self.qq_ready {
            self.astrbot_status = "等待 QQ 会话就绪后自动连接".into();
            return;
        }
        // 桥接偶尔只发 session_ready、不带账号；固定接管账号可以兜底，别让 X-Self-ID 卡在 0。
        if crate::astrbot::state().account_id() <= 0
            && let Ok(id) = self.qq_account.trim().parse::<i64>()
            && id > 0
        {
            crate::astrbot::state().set_account(id, "");
        }
        if crate::astrbot::state().account_id() <= 0 {
            self.astrbot_status = "等待 QQ 账号信息后自动连接".into();
            return;
        }
        let Some(w) = self.waker.clone() else {
            self.astrbot_status = "等待界面就绪后自动连接 AstrBot".into();
            return;
        };
        self.svc.note("直连：开始连接 AstrBot 6199/ws");
        self.connect_astrbot(w);
        self.pending_direct = false;
    }

    /// 每帧先抽干后台线程送来的事件。
    pub(crate) fn drain(&mut self) {
        crate::health::mark_main_tick();
        // AstrBot 直连状态：后台线程每帧最多送几条，攒完再改 UI，避免借冲突
        if let Some(rx) = self.astrbot_rx.take() {
            let mut batch = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                batch.push(ev);
            }
            for ev in batch {
                match ev {
                    astrbot::Event::Status(s) => {
                        // 直连线程会每 3 秒重试；同一句状态只记一次，免得刷屏。
                        if self.astrbot_status != s {
                            self.svc.note(format!("AstrBot：{s}"));
                            self.astrbot_status = s;
                        }
                    }
                    astrbot::Event::Connected(on) => {
                        if self.astrbot_connected != on {
                            self.svc.note(if on {
                                "AstrBot：反向 WS 已连接"
                            } else {
                                "AstrBot：反向 WS 断开"
                            });
                        }
                        self.astrbot_connected = on;
                    }
                    astrbot::Event::Action { action, ok } => {
                        self.astrbot_status = format!(
                            "AstrBot action {action}：{}",
                            if ok { "成功" } else { "失败" }
                        );
                        if !ok {
                            self.svc.note(format!("AstrBot action {action} 失败"));
                        }
                    }
                }
            }
            self.astrbot_rx = Some(rx);
        }
        // 插件配置解析失败在这里说话（只说一次）
        if let Some(e) = self.host.load_error.take() {
            self.status = e;
        }
        // 同步发送通道给插件（撤回等动作要按通道拆参）
        let chan = self.tx.chan().code();
        CHAN.store(chan, std::sync::atomic::Ordering::Relaxed);
        self.host.set_chan(chan_kind());
        // OneBot 服务端的发送请求走独立泵（onebot-outbox），不在这里抽。
        let mut batch: Vec<UiEvent> = Vec::new();
        for rx in [&self.rx, &self.bridge_rx].into_iter().flatten() {
            while let Ok(ev) = rx.try_recv() {
                batch.push(ev);
            }
        }
        for ev in batch {
            match ev {
                UiEvent::WsConnected(connected) => {
                    self.ws_connected = connected;
                    if !connected && !self.tx.bridge_up() {
                        self.qq_ready = false;
                        if let Some(ob) = onebot::state() {
                            ob.set_online(false);
                        }
                        astrbot::state().set_online(false);
                    }
                }
                UiEvent::Status(s) => {
                    // 断开后别让插件心跳继续跑（签到这类动作会立刻失败）
                    if s.contains("断开") {
                        self.qq_ready = false;
                        if let Some(ob) = onebot::state() {
                            ob.set_online(false);
                        }
                        astrbot::state().set_online(false);
                        if self.svc.cfg.mode == services::Mode::Direct {
                            self.disconnect_astrbot();
                            self.pending_direct = true;
                        }
                    }
                    self.status = s;
                }
                UiEvent::Account { user_id, nickname } => {
                    // 登录就绪：OneBot 的 get_login_info / self_id 从这里来
                    if user_id > 0 {
                        if let Some(ob) = onebot::state() {
                            ob.set_account(user_id, nickname.clone());
                            ob.set_online(true);
                            // 热附着只带 self_id，不带昵称；登录后补一次资料。
                            onebot::probe_nickname();
                        }
                        let ab = astrbot::state();
                        ab.set_account(user_id, nickname.clone());
                        ab.set_online(true);
                        if !nickname.is_empty() {
                            self.names
                                .entry(("private", user_id))
                                .or_insert_with(|| nickname.clone());
                        }
                    }
                    self.qq_ready = true;
                    self.try_direct();
                    let detail = if user_id > 0 {
                        format!("登录账号 {user_id} 已就绪")
                    } else {
                        "QQ 会话就绪（未拿到账号）".into()
                    };
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "session_ready".into(),
                        detail,
                        born: std::time::Instant::now(),
                    });
                }
                UiEvent::Raw(mut v) => {
                    // 上游 notice / request 原样进 OneBot 总线；缺 self_id / time 的补齐
                    let known = onebot::state()
                        .map(|ob| ob.account_id())
                        .filter(|id| *id > 0)
                        .unwrap_or_else(|| astrbot::state().account_id());
                    if v.get("self_id")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0)
                        == 0
                        && known > 0
                    {
                        v["self_id"] = serde_json::json!(known);
                    }
                    if v.get("time")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0)
                        == 0
                    {
                        v["time"] = serde_json::json!(onebot::unix_now());
                    }
                    if let Some(ob) = onebot::state() {
                        ob.publish(v.clone());
                    }
                    astrbot::state().publish(v);
                }
                UiEvent::Message {
                    time,
                    from,
                    text,
                    mtype,
                    id,
                    uid,
                    self_id,
                    msg_id,
                    ats,
                    images,
                    card,
                    raw,
                } => {
                    // 多账号同时在线时只接管固定账号。self_id 来自 QQ 会话本身，
                    // 比 PID / 昵称可靠；留空保持旧的“单账号不限制”行为。
                    let target = self.qq_account.trim().parse::<i64>().ok();
                    if let Some(target) = target {
                        if self_id != target {
                            if !self.qq_account_mismatch {
                                self.qq_account_mismatch = true;
                                self.status = format!(
                                    "已忽略其它 QQ 账号（{}）的消息；固定接管 {}",
                                    self_id, target
                                );
                            }
                            continue;
                        }
                        self.qq_account_mismatch = false;
                    }
                    let mt: &'static str = if mtype == "group" { "group" } else { "private" };
                    // 消息自带的 self_id 是兜底：桥接没发 session_ready 时也能认账号
                    if self_id > 0 {
                        if let Some(ob) = onebot::state() {
                            if ob.account_id() == 0 {
                                ob.set_account(self_id, "");
                                ob.set_online(true);
                            }
                        }
                        let ab = astrbot::state();
                        if ab.account_id() == 0 {
                            ab.set_account(self_id, "");
                            ab.set_online(true);
                        }
                    }
                    // 转发给 OneBot 服务端；没起服务时 state() 是 None，开销就一次读
                    if let Some(ob) = onebot::state() {
                        let mid = ob.intern_msg_id(&msg_id);
                        if !msg_id.is_empty() {
                            ob.remember_ref(mid, mt, id);
                        }
                        ob.publish(onebot::event::message(&onebot::event::Message {
                            time: onebot::unix_now(),
                            self_id,
                            message_type: mt,
                            sub_type: if mt == "group" { "normal" } else { "friend" },
                            target_id: id,
                            user_id: uid,
                            nickname: &from,
                            message_id: mid,
                            self_sent: self_id != 0 && uid == self_id,
                            raw: &raw,
                            fallback_text: &text,
                        }));
                    }
                    // 直连 AstrBot 也收一份同样的 OneBot 事件
                    {
                        let ab = astrbot::state();
                        let mid = ab.intern_msg_id(&msg_id);
                        if !msg_id.is_empty() {
                            ab.remember_ref(mid, mt, id);
                        }
                        ab.publish(onebot::event::message(&onebot::event::Message {
                            time: onebot::unix_now(),
                            self_id,
                            message_type: mt,
                            sub_type: if mt == "group" { "normal" } else { "friend" },
                            target_id: id,
                            user_id: uid,
                            nickname: &from,
                            message_id: mid,
                            self_sent: self_id != 0 && uid == self_id,
                            raw: &raw,
                            fallback_text: &text,
                        }));
                    }
                    self.last_target = Some((mt, id));
                    self.touch_session(mt, id);
                    // 学习发送者昵称（用于会话与消息显示）。
                    // 纯数字的 from 是兜底的 QQ 号不是名字，别学——
                    // 否则私聊会话显示成「1234567 (1234567)」。
                    if uid > 0 && from.chars().any(|c| !c.is_ascii_digit()) {
                        self.names
                            .entry(("private", uid))
                            .or_insert_with(|| from.clone());
                    }
                    // 自己发的消息（AI 回复经 OneBot 回显）不再当成"别人说的话"
                    let is_self = self_id != 0 && uid == self_id;
                    let at_me = text.contains("[@我]")
                        || (self_id != 0 && text.contains(&format!("[CQ:at,qq={self_id}]")));
                    self.push_msg(Msg {
                        from: from.clone(),
                        time,
                        text: text.clone(),
                        images: images.clone(),
                        mine: false,
                        sess: Some((mt, id)),
                        born: std::time::Instant::now(),
                    });
                    // 插件流水线：命令优先，可能产生回复 / 动作 / 后台任务。
                    // 外置 / 直连模式由 AstrBot 接管，RustQQ 不再自动回，避免双回。
                    if !self.svc.cfg.mode.takeover() {
                        let outs = self.host.on_message(
                            &MsgCtx {
                                mtype: mt,
                                id,
                                uid,
                                name: from,
                                self_id,
                                mine: is_self,
                                at_me,
                                ats,
                                images: images.clone(),
                                card: card.clone(),
                                msg_id,
                            },
                            &text,
                        );
                        self.dispatch_outs(mt, id, outs, "插件");
                        // 别人说的话交给大模型，按人格提示词回一句；命令不接话
                        if !is_self && plugins::parse_command(&text).is_none() {
                            self.maybe_llm_reply(mt, id, &text, at_me, &images);
                        }
                    }
                }
                UiEvent::Names { mtype, entries } => {
                    for (id, name) in entries {
                        self.names.insert((mtype, id), name);
                        self.touch_session(mtype, id);
                    }
                }
                UiEvent::ActionReply {
                    mtype,
                    id,
                    label,
                    ok,
                    message,
                } => {
                    // 静默动作（签到 / 点赞 / 发说说）的回执：成败都要让发起人看见
                    let text = if ok {
                        format!("✅ {label}成功")
                    } else {
                        format!("❌ {label}失败：{message}")
                    };
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "plugin.action".into(),
                        detail: text.clone(),
                        born: std::time::Instant::now(),
                    });
                    self.touch_session(mtype, id);
                    self.dispatch_outs(mtype, id, vec![Out::text(text)], "插件");
                }
                UiEvent::Event {
                    time,
                    kind,
                    detail,
                    target,
                } => {
                    if kind == "session_ready" {
                        self.qq_ready = true;
                    }
                    self.push_event(Event {
                        time: time.clone(),
                        kind: kind.clone(),
                        detail: detail.clone(),
                        born: std::time::Instant::now(),
                    });
                    let outs = self.host.on_event(&kind, &detail);
                    match target {
                        Some((mt, tid)) => self.dispatch_outs(mt, tid, outs, "插件"),
                        None => {
                            for o in outs {
                                if let Out::Msg(segs) = o {
                                    self.push_event(Event {
                                        time: "--:--:--".into(),
                                        kind: "plugin".into(),
                                        detail: format!(
                                            "（无会话目标，未发送）{}",
                                            segs_display(&segs)
                                        ),
                                        born: std::time::Instant::now(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        // AstrBot 首次启动可能要一两分钟；账号就绪后持续尝试，别只试一次。
        if self.pending_direct && self.svc.cfg.mode == services::Mode::Direct {
            self.try_direct();
        }
        // 内置运行时首次解压：完成后自动继续外置链路，不需要用户再点一次。
        if self.pending_external
            && self.svc.cfg.mode == services::Mode::External
            && crate::runtime::done()
        {
            self.pending_external = false;
            self.svc.note("内置运行时已就绪，继续启动外置链路");
            self.apply_external();
            let _ = save_settings(self);
        }
        // ---- 大模型回包 ----
        let mut llm_events = Vec::new();
        if let Some(rx) = &self.llm_rx {
            while let Ok(ev) = rx.try_recv() {
                llm_events.push(ev);
            }
        }
        for ev in llm_events {
            match ev {
                llm::LlmEvent::Reply {
                    mtype,
                    id,
                    text,
                    label,
                } => {
                    // 人格接话才记历史；插件翻译没登记 pending，这里自然跳过
                    if let Some(q) = self.llm_pending.remove(&(mtype, id)) {
                        self.push_llm_history(mtype, id, q, text.clone());
                    }
                    self.llm_state = format!("已收到回复（{} 字）", text.chars().count());
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "llm.reply".into(),
                        detail: format!("{}：{}", label, clip(&text, 90)),
                        born: std::time::Instant::now(),
                    });
                    let sent = self.enqueue_text(mtype, id, &text);
                    self.push_msg(Msg {
                        from: label,
                        time: "--:--".into(),
                        text: if sent {
                            text
                        } else {
                            format!("{text}  （未发送：未连接）")
                        },
                        images: vec![],
                        mine: true,
                        sess: Some((mtype, id)),
                        born: std::time::Instant::now(),
                    });
                }
                llm::LlmEvent::Error { mtype, id, error } => {
                    // 失败就不留这半轮，免得下次带着「有问无答」的历史
                    self.llm_pending.remove(&(mtype, id));
                    self.llm_state = format!("调用失败：{error}");
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "llm.error".into(),
                        detail: format!("目标 {mtype} {id}：{error}"),
                        born: std::time::Instant::now(),
                    });
                }
            }
        }
        // ---- 插件后台任务回包（网络 / 渲染） ----
        let mut jobs = Vec::new();
        if let Some(rx) = &self.job_rx {
            while let Ok(j) = rx.try_recv() {
                jobs.push(j);
            }
        }
        for job in jobs {
            match job.result {
                Ok(out) => self.dispatch_outs(job.mtype, job.id, vec![out], &job.label),
                Err(e) => {
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "plugin.error".into(),
                        detail: format!("{}：{}", job.label, e),
                        born: std::time::Instant::now(),
                    });
                    let msg = format!(
                        "{}失败：{}",
                        job.label.split(':').next().unwrap_or("操作"),
                        e
                    );
                    self.dispatch_outs(job.mtype, job.id, vec![Out::text(msg)], "插件");
                }
            }
        }
        // 后台脉搏：不管有没有连上 QQ 都跳。输入源（RSS 之类）要一直抓，
        // 抓到的东西先落库，等连上了再由 tick 推出去。
        if self
            .last_beat
            .map(|t| t.elapsed().as_secs() >= 5)
            .unwrap_or(true)
        {
            self.last_beat = Some(std::time::Instant::now());
            self.host.heartbeat();
        }
        // 插件定时心跳：订阅推送之类（约 5 秒一次，具体间隔由插件自己控制）
        // 没挂接 QQ、也没有 OneBot 通道时先不跑：插件会把"今天已经自动签到"记下来，
        // 在没连上的空窗里跑一次，等于白白用掉当天的机会。
        let link_up = self.link_ready();
        let tick_due = link_up
            && self
                .last_tick
                .map(|t| t.elapsed().as_secs() >= 5)
                .unwrap_or(true);
        if tick_due {
            self.last_tick = Some(std::time::Instant::now());
            for (room, out) in self.host.tick() {
                if room <= 0 {
                    // 不对准任何会话的定时动作（比如定时发说说）直接下发给 bridge
                    if matches!(out, Out::Action { .. }) {
                        self.dispatch_outs("group", 0, vec![out], "插件");
                    }
                    continue;
                }
                // 推送目标可能还没在会话列表里，先登记，不然消息页看不到
                self.touch_session("group", room);
                self.dispatch_outs("group", room, vec![out], "插件");
            }
        }
        // 给进程内监控插件留一份最新状态：连接、账号、通道、主循环心跳。
        // 这里只写共享快照，不触发任何网络或插件逻辑。
        let account_id = crate::astrbot::state().account_id().max(
            self.qq_account
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .unwrap_or(0),
        );
        let (chain_ok, chain_detail) = match self.svc.cfg.mode {
            services::Mode::Native | services::Mode::Direct => (
                self.qq_ready,
                if self.qq_ready {
                    format!("QQ 会话就绪（{}）", chan_kind())
                } else {
                    "QQ 会话未就绪".to_string()
                },
            ),
            services::Mode::External => {
                let kind = self.svc.cfg.endpoint.kind();
                let st = self.svc.status(kind);
                (st.running(), format!("{}：{}", kind.name(), st.label()))
            }
        };
        crate::health::publish(
            self.svc.cfg.mode.name(),
            self.qq_ready,
            account_id,
            chan_kind(),
            self.tx.bridge_up() || self.tx.ws_up(),
            chain_ok,
            &chain_detail,
            &self.status,
        );
        self.host.save_if_dirty();
    }

    /// 收到别人的消息：配好大模型 API Key 就发一次请求，
    /// system 用当前人格提示词，user 用对方这句话。
    /// 群聊该不该接话：真正 @ 了机器人，或开了「喊名字」且文本里有人格名。
    /// 单独拎出来是为了能测：以前按 "[CQ:at" 放行，@ 别人也会插话。
    pub(crate) fn group_wake(at_me: bool, wake_name: bool, persona_name: &str, text: &str) -> bool {
        if at_me {
            return true;
        }
        wake_name && !persona_name.trim().is_empty() && text.contains(persona_name)
    }

    pub(crate) fn maybe_llm_reply(
        &mut self,
        mtype: &'static str,
        id: i64,
        user_text: &str,
        at_me: bool,
        images: &[String],
    ) {
        if self.llm_key.trim().is_empty() || user_text.trim().is_empty() {
            return;
        }
        // 群聊只认「真正 @ 了机器人」（at_me 由 self_id 精确匹配算出来），
        // 不再按"[CQ:at"放行——那会让 @ 别人也插话。
        // 喊人格名是可选唤醒（默认关），避免群里聊到这几个字就接话。
        if mtype == "group"
            && !Self::group_wake(at_me, self.llm_wake_name, &self.persona_name, user_text)
        {
            return;
        }
        // 同会话 2 秒冷却：避免一条消息的回显 / 连续消息把请求打成连环
        let now = std::time::Instant::now();
        if let Some(((mt, cid), at)) = self.llm_last {
            if mt == mtype && cid == id && now.duration_since(at).as_secs_f32() < 2.0 {
                return;
            }
        }
        self.llm_last = Some(((mtype, id), now));
        // 记住这次提问：回复回来时和答案一起写进历史
        self.llm_pending.insert((mtype, id), user_text.to_string());
        let history: Vec<(bool, String)> = self
            .llm_hist
            .get(&(mtype, id))
            .map(|d| d.iter().cloned().collect())
            .unwrap_or_default();
        // 长期记忆：挑相关条目拼在 system 后面（记忆插件关了就没有）
        let mut system = self.persona_prompt.clone();
        if let Some(hint) = self.host.memory_hint(mtype, id, user_text) {
            system.push_str("\n\n");
            system.push_str(&hint);
        }
        self.llm_call_hist(
            mtype,
            id,
            system,
            user_text.to_string(),
            self.persona_name.clone(),
            history,
            images.to_vec(),
        );
    }

    fn link_ready(&self) -> bool {
        if self.tx.bridge_up() {
            self.qq_ready
        } else {
            self.tx.ws_up() && self.ws_connected
        }
    }

    /// 把插件输出分发出去：消息直接发，动作走通道，
    /// 大模型 / 后台任务进各自的线程，结果再回这里。
    pub(crate) fn dispatch_outs(
        &mut self,
        mtype: &'static str,
        id: i64,
        outs: Vec<Out>,
        from: &str,
    ) {
        for out in outs {
            match out {
                Out::Msg(segs) => {
                    let display = segs_display(&segs);
                    // 插件发的图（表情包 / 词云 / 随机图）也进消息列表，显示缩略图
                    let imgs: Vec<String> = segs
                        .iter()
                        .filter_map(|s| match s {
                            Segment::Image(p) => Some(p.clone()),
                            _ => None,
                        })
                        .collect();
                    let allowed = self.send_allowed(mtype, id);
                    let sent = allowed && self.enqueue_segs(mtype, id, &segs);
                    self.push_msg(Msg {
                        from: from.to_string(),
                        time: "--:--".into(),
                        text: if sent {
                            display
                        } else if !allowed {
                            format!("{display}  （测试白名单拦截）")
                        } else {
                            format!("{display}  （未发送：尚未连接）")
                        },
                        images: imgs,
                        mine: true,
                        sess: Some((mtype, id)),
                        born: std::time::Instant::now(),
                    });
                }
                Out::Action { request, reply } => {
                    let act = request
                        .get("action")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("?")
                        .to_string();
                    if !self.action_allowed(&request) {
                        self.push_event(Event {
                            time: "--:--:--".into(),
                            kind: "send.blocked".into(),
                            detail: format!("测试白名单：已拦截动作 {act}"),
                            born: std::time::Instant::now(),
                        });
                        continue;
                    }
                    let ok = self.tx.send_action(request, reply);
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "plugin.action".into(),
                        detail: if ok {
                            format!("{act} 已下发")
                        } else {
                            format!("{act} 未发送：尚未连接")
                        },
                        born: std::time::Instant::now(),
                    });
                }
                Out::Llm {
                    label,
                    system,
                    user,
                } => {
                    // 插件没带 system（关键词回复留空 = 让 AI 自己接）时用当前人格提示词
                    let system = if system.trim().is_empty() {
                        self.persona_prompt.clone()
                    } else {
                        system
                    };
                    self.llm_call(mtype, id, system, user, label);
                }
                Out::Task { label, job } => {
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "plugin.task".into(),
                        detail: format!("{label} 执行中…"),
                        born: std::time::Instant::now(),
                    });
                    let tx = self.job_sender();
                    let waker = self.waker.clone();
                    std::thread::spawn(move || {
                        let result = job();
                        let _ = tx.send(JobResult {
                            mtype,
                            id,
                            label,
                            result,
                        });
                        if let Some(w) = waker {
                            w.wake();
                        }
                    });
                }
                Out::Batch(outs) => self.dispatch_outs(mtype, id, outs, from),
            }
        }
    }

    /// 后台任务通道（懒初始化，和大模型通道同样式）。
    pub(crate) fn job_sender(&mut self) -> Sender<JobResult> {
        if self.job_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.job_tx = Some(tx);
            self.job_rx = Some(rx);
        }
        self.job_tx.as_ref().cloned().expect("job channel")
    }

    /// 发一次大模型调用（人格接话 / 插件翻译等共用）。with_history 版才带上下文。
    pub(crate) fn llm_call(
        &mut self,
        mtype: &'static str,
        id: i64,
        system: String,
        user: String,
        label: String,
    ) {
        self.llm_call_hist(mtype, id, system, user, label, Vec::new(), Vec::new());
    }

    /// 带历史轮次的调用：只在人格接话路径用，插件（翻译等）走空历史。
    pub(crate) fn llm_call_hist(
        &mut self,
        mtype: &'static str,
        id: i64,
        system: String,
        user: String,
        label: String,
        history: Vec<(bool, String)>,
        images: Vec<String>,
    ) {
        let Some(waker) = self.waker.clone() else {
            return;
        };
        if self.llm_key.trim().is_empty() {
            self.push_event(Event {
                time: "--:--:--".into(),
                kind: "llm.error".into(),
                detail: "大模型未配置 API Key，无法使用".into(),
                born: std::time::Instant::now(),
            });
            return;
        }
        if self.llm_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.llm_tx = Some(tx);
            self.llm_rx = Some(rx);
        }
        let Some(tx) = self.llm_tx.as_ref().cloned() else {
            return;
        };
        self.llm_state = format!("请求中：{} …", self.llm_model);
        // 诊断：这条请求到底带没带图、图在不在盘上（-1 表示文件不存在）
        let img_note = if images.is_empty() {
            "纯文字".to_string()
        } else {
            let ok: Vec<u64> = images
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len() / 1024)
                .collect();
            format!("图 {}/{} 张（{}KB）", ok.len(), images.len(), ok.iter().sum::<u64>())
        };
        self.push_event(Event {
            time: "--:--:--".into(),
            kind: "llm.request".into(),
            detail: format!(
                "{} · {} · {label} · {img_note}",
                self.llm_model,
                clip(self.llm_base.trim(), 60)
            ),
            born: std::time::Instant::now(),
        });
        llm::spawn(
            llm::Request {
                base: self.llm_base.clone(),
                key: self.llm_key.clone(),
                model: self.llm_model.clone(),
                system,
                history,
                user,
                images,
                label,
                mtype,
                id,
            },
            tx,
            waker,
        );
    }

    /// 把一轮问答写进会话历史，按轮数与总字数裁剪（成对裁，不留孤立的半轮）。
    pub(crate) fn push_llm_history(
        &mut self,
        mtype: &'static str,
        id: i64,
        question: String,
        answer: String,
    ) {
        let d = self.llm_hist.entry((mtype, id)).or_default();
        d.push_back((true, question));
        d.push_back((false, answer));
        while d.len() > LLM_HISTORY_TURNS * 2 {
            d.pop_front();
        }
        while d.len() > 2
            && d.iter().map(|(_, s)| s.chars().count()).sum::<usize>() > LLM_HISTORY_CHARS
        {
            d.pop_front();
            d.pop_front();
        }
    }

    /// 消息入列：超上限裁掉最旧的，长跑内存不无限涨。
    pub(crate) fn push_msg(&mut self, m: Msg) {
        self.messages.push(m);
        if self.messages.len() > MESSAGE_CAP {
            let excess = self.messages.len() - MESSAGE_CAP;
            self.messages.drain(0..excess);
        }
    }

    /// 事件入列（最新在前）：超上限裁掉最旧的。
    pub(crate) fn push_event(&mut self, e: Event) {
        // 统一进「日志」页的内存环；self.events 只留一份给内部状态 / 测试。
        logs::log(format!("[{}] {}  {}", e.time, e.kind, e.detail));
        self.events.insert(0, e);
        if self.events.len() > EVENT_CAP {
            self.events.truncate(EVENT_CAP);
        }
    }

    /// 把文本排入发送队列（QQ 桥接优先，其次 OneBot WS）。
    /// 返回 false 只表示没有可用通道；入队后的失败由状态栏「QQ 发送失败: …」提示，
    /// 所以这个 bool 是"排上队没有"，不是"对方收到没有"。
    pub(crate) fn enqueue_text(&mut self, mtype: &'static str, id: i64, text: &str) -> bool {
        self.enqueue_segs(mtype, id, &vec![Segment::text(text)])
    }

    /// 测试发送白名单：开启时只有名单里的会话允许出站（消息与动作共用）。
    pub(crate) fn send_allowed(&self, mtype: &str, id: i64) -> bool {
        if !self.test_only {
            return true;
        }
        let list = if mtype == "group" {
            parse_id_list(&self.test_groups_text)
        } else {
            parse_id_list(&self.test_uids_text)
        };
        list.contains(&id)
    }

    /// 动作类出站的白名单判断：带目标群的按群判断、带目标人的按 QQ 判断，
    /// 两头都没有的（发说说这类往公共空间发的）测试期不执行。
    pub(crate) fn action_allowed(&self, req: &serde_json::Value) -> bool {
        if !self.test_only {
            return true;
        }
        let params = req.get("params");
        let id_of = |k: &str| {
            params
                .and_then(|p| p.get(k))
                .and_then(serde_json::Value::as_i64)
        };
        // send_msg 私聊带 user_id、群聊带 group_id，群管 / 签到 / 点赞也都带其中之一
        if let Some(g) = id_of("group_id") {
            return self.send_allowed("group", g);
        }
        if let Some(u) = id_of("user_id") {
            return self.send_allowed("private", u);
        }
        false
    }

    /// 段数组 → bridge 的 `send_msg` 请求。图片描述符生成失败会随请求一起返回，
    /// 由调用方决定什么时候进日志（构造本身不碰日志，才能在传输层里按需构造）。
    pub(crate) fn send_request(
        mtype: &'static str,
        id: i64,
        segs: &OutMsg,
    ) -> (serde_json::Value, Vec<String>) {
        let mut errors: Vec<String> = Vec::new();
        let mut arr = Vec::with_capacity(segs.len());
        for s in segs {
            match s {
                Segment::Text(t) => {
                    arr.push(serde_json::json!({"type": "text", "data": {"text": t}}));
                }
                Segment::At(q) => {
                    let qq = if *q == -1 {
                        "all".to_string()
                    } else {
                        q.to_string()
                    };
                    arr.push(serde_json::json!({"type": "at", "data": {"qq": qq}}));
                }
                Segment::Image(p) => {
                    match imgtool::media_desc(p) {
                        Ok(desc) => {
                            arr.push(serde_json::json!({"type": "image", "data": {"openqq_media": desc}}));
                        }
                        Err(e) => {
                            errors.push(format!("图片发送失败: {e}"));
                            arr.push(serde_json::json!({"type": "text", "data": {"text": "[图片发送失败]"}}));
                        }
                    }
                }
            }
        }
        let params = if mtype == "group" {
            serde_json::json!({"message_type": "group", "group_id": id, "message": arr})
        } else {
            serde_json::json!({"message_type": "private", "user_id": id, "message": arr})
        };
        (
            serde_json::json!({"action": "send_msg", "params": params}),
            errors,
        )
    }

    /// 消息段发送：桥接走段数组（图片带 openqq_media 描述符），WS 走 CQ 码字符串。
    pub(crate) fn enqueue_segs(&mut self, mtype: &'static str, id: i64, segs: &OutMsg) -> bool {
        if segs.is_empty() {
            return false;
        }
        if !self.send_allowed(mtype, id) {
            self.push_event(Event {
                time: "--:--:--".into(),
                kind: "send.blocked".into(),
                detail: format!(
                    "测试白名单：已拦截发往{} {} 的消息",
                    if mtype == "group" { "群" } else { " QQ " },
                    id
                ),
                born: std::time::Instant::now(),
            });
            return false;
        }
        // 两条通道的载荷形状不一样（桥接要段数组、图片要生成描述符；WS 要 CQ 码），
        // 交给传输层挑，只构造真正走的那一份。
        let mut errors: Vec<String> = Vec::new();
        let sent = self.tx.send_message(
            mtype,
            id,
            || {
                let (request, errs) = Self::send_request(mtype, id, segs);
                errors = errs;
                request
            },
            || segs_to_cq(segs),
        );
        for e in errors {
            self.push_event(Event {
                time: "--:--:--".into(),
                kind: "plugin.error".into(),
                detail: e,
                born: std::time::Instant::now(),
            });
        }
        sent
    }

    /// 会话进入列表（最近活跃提到最前）。
    pub(crate) fn touch_session(&mut self, mt: &'static str, id: i64) {
        if id == 0 {
            return;
        }
        self.sessions.retain(|&s| s != (mt, id));
        self.sessions.insert(0, (mt, id));
    }

    /// 会话名（群名 / 昵称），未知名返回 None。
    pub(crate) fn name_of(&self, mt: &'static str, id: i64) -> Option<String> {
        self.names.get(&(mt, id)).cloned()
    }

    /// 会话显示文本：「群名 (20002)」，没有名字就退回「群 20002」。
    pub(crate) fn session_label(&self, mt: &'static str, id: i64) -> String {
        match self.name_of(mt, id) {
            Some(n) => format!("{n} ({id})"),
            None => {
                if mt == "group" {
                    format!("群 {id}")
                } else {
                    format!("用户 {id}")
                }
            }
        }
    }

    /// 实际发送目标：手动选定优先，否则跟随最近会话。
    pub(crate) fn effective_target(&self) -> Option<(&'static str, i64)> {
        self.sel_target.or(self.last_target)
    }

    pub(crate) fn target_label(&self) -> String {
        match self.effective_target() {
            Some((mt, id)) => self.session_label(mt, id),
            None => "暂无会话".into(),
        }
    }
}

impl App for OpenQq {
    fn close_requested(&mut self, _window: cpui::Window) -> bool {
        // 关窗是最后一个能查到 HWND 的时机：记下位置，下次从原地打开。
        if let Some(pos) = window_state::current_position() {
            self.window_pos = Some(pos);
        }
        // 正常退出时把内置协议端一起收掉，别让它们继续挂着 QQ 接消息。
        // Reused 的外部实例只会解除标记，不会被误杀；崩溃残留由启动时 kill_orphans 清。
        self.stop_service_if_running(services::Kind::NapCat);
        self.stop_service_if_running(services::Kind::SnowLuma);
        save_window_pos(self);
        true
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        // 帧计数：自绘动效（滑入 / 淡入 / 切页过渡）的时间轴
        self.frame = self.frame.wrapping_add(1);
        self.fps.tick();
        // 外观（主题色 / 背景）先落地，本帧的控件就按新主题画
        self.apply_look(ui);
        // 自测用：RUSTQQ_DEMO_CYCLE=1 时每 700ms 自动翻一页，
        // 让过渡动画连续跑，方便不用鼠标也能量帧率（自动化测帧只认这个）。
        if util::env_os("DEMO_CYCLE").is_some() {
            let now = std::time::Instant::now();
            if self
                .demo_at
                .is_none_or(|t| now.duration_since(t).as_millis() >= 700)
            {
                self.demo_at = Some(now);
                self.page = self.page.next();
            }
        }
        // 每帧记住唤醒器：大模型线程拿到回复后用它触发重绘
        self.waker = Some(ui.waker());
        // 自测用：RUSTQQ_DEMO_CYCLE=1 时另起线程每 16ms 唤醒一次，
        // 否则「靠帧驱动帧」会自我熄火（没有帧就没人调 ui()，切页也就停了）。
        if util::env_os("DEMO_CYCLE").is_some() && !self.demo_started {
            self.demo_started = true;
            let w = ui.waker();
            std::thread::spawn(move || {
                for _ in 0..900 {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                    w.wake();
                }
            });
        }
        // 定时任务不能靠帧驱动：窗口在后台或被遮挡时可能不重绘，
        // 订阅推送就会停摆。这里每 3 秒主动唤醒一帧，drain 里的心跳照常跑。
        if !self.tick_waker_started {
            self.tick_waker_started = true;
            let w = ui.waker();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    w.wake();
                }
            });
        }
        if self.pending_connect {
            self.pending_connect = false;
            let (rx, tx) = ws::start(self.ws_url.clone(), self.ws_token.clone(), ui.waker());
            self.rx = Some(rx);
            self.ws_connected = false;
            self.tx.attach_ws(tx);
        }
        if self.pending_attach {
            self.pending_attach = false;
            // 启动即接管：有常驻 hook 就直接重连；没有则按设置自动重启 QQ 安装 hook。
            match util::native_paths() {
                Ok((launch, bootstrap, payload)) => {
                    let account = self.qq_account.trim().parse::<i64>().ok();
                    let (rx, tx) = transport::qqbridge::start(
                        self.qq_root.clone(),
                        launch,
                        bootstrap,
                        payload,
                        account,
                        self.qq_auto_attach,
                        ui.waker(),
                    );
                    self.bridge_rx = Some(rx);
                    self.tx.attach_bridge(tx);
                }
                Err(e) => self.status = e,
            }
        }
        self.drain();
        ui.row().fill().children(|ui| {
            // 侧边栏：壁纸模式下别太透，非选中项的文字要压得住背景图。
            let side_bg =
                ui.theme()
                    .background
                    .alpha(if self.look.has_wall() { 0.72 } else { 1.0 });
            ui.column()
                .w(200)
                .h_fill()
                .p(8)
                .gap(2)
                .bg(side_bg)
                .children(|ui| {
                    ui.sidebar_label("RustQQ");
                    let mut selected = None;
                    for (page, name, icon) in [
                        (Page::Messages, "消息", IconName::MessageSquare),
                        (Page::Events, "日志", IconName::Terminal),
                        (Page::Plugins, "插件", IconName::Braces),
                        (Page::Persona, "人格", IconName::User),
                        (Page::Look, "外观", IconName::Palette),
                        (Page::Connections, "连接", IconName::Link),
                        (Page::Workbench, "工作台", IconName::Zap),
                        (Page::Settings, "设置", IconName::Settings),
                        (Page::About, "关于", IconName::Info),
                    ] {
                        let rect = ui
                            .sidebar_item(&mut self.page, page, name)
                            .icon(icon)
                            .response()
                            .rect();
                        if self.page == page {
                            selected = Some(rect);
                        }
                    }
                    // 点击靠前的条目时，旧选项在循环后面；只跟随当前选项。
                    if let Some(r) = selected.filter(|r| r.h > 0.0) {
                        let target = r.y + r.h * 0.5;
                        if self.look.reduce_motion || self.nav_y.target == 0.0 {
                            self.nav_y.snap(target);
                        }
                        self.nav_y.to(target);
                        let duration = self.nav_y.nav_duration();
                        let (y, moving) = self.nav_y.sample(std::time::Instant::now(), duration);
                        if moving {
                            ui.request_repaint();
                        }
                        // 短暂拉长再收拢，跨度再大也不遮住文字。
                        let span = self.nav_y.target - self.nav_y.from;
                        let t = if span.abs() > 0.01 {
                            ((y - self.nav_y.from) / span).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        let h = 16.0 + 4.0 * t * (1.0 - t) * (span.abs() * 0.2).min(12.0);
                        let accent = ui.theme().accent;
                        ui.overlay(Place::At(r.x - 5.0, y - h * 0.5))
                            .w(3)
                            .h(h)
                            .rounded_full()
                            .bg(accent)
                            .children(|_| {});
                    }
                    ui.spacer();
                    ui.sidebar_label(format!("状态：{}", self.status));
                });
            // 主区域
            ui.column().fill().children(|ui| {
                ui.row().w_fill().px(16).py(10).gap(10).children(|ui| {
                    let title = match self.page {
                        Page::Messages => "消息",
                        Page::Events => "日志",
                        Page::Plugins => "插件",
                        Page::Persona => "人格",
                        Page::Look => "外观",
                        Page::Connections => "连接",
                        Page::Workbench => "工作台",
                        Page::Settings => "设置",
                        Page::About => "关于",
                    };
                    ui.heading(title);
                    let (link_text, link_on) = match self.svc.cfg.mode {
                        services::Mode::External => {
                            let on = self.svc.status(services::Kind::AstrBot).running();
                            (if on { "托管中" } else { "未连接" }, on)
                        }
                        services::Mode::Direct => {
                            let on = self.astrbot_connected;
                            (if on { "直连中" } else { "未连接" }, on)
                        }
                        services::Mode::Native => {
                            let on = self.link_ready();
                            (if on { "已连接" } else { "未连接" }, on)
                        }
                    };
                    if link_on {
                        ui.badge(link_text).icon(IconName::Circle);
                    } else {
                        ui.badge(link_text);
                    }
                });
                ui.separator();
                // 正文保持原位，连续切页时不反复闪白。
                if self.last_page != Some(self.page) {
                    if self.last_page.is_some() && self.page_reveal.t0.is_none() {
                        self.page_reveal.replay();
                    } else if self.last_page.is_none() {
                        self.page_reveal.snap(1.0);
                    }
                    self.last_page = Some(self.page);
                }
                let (reveal, more) = self.page_reveal.step(self.look.reduce_motion);
                if more {
                    ui.request_repaint();
                }
                let page = self.page;
                ui.column()
                    .fill()
                    .opacity(0.94 + 0.06 * reveal)
                    .children(|ui| match page {
                        Page::Messages => self.messages_page(ui),
                        Page::Events => self.events_page(ui),
                        Page::Plugins => page_sheet(ui, |ui| self.plugins_page(ui)),
                        Page::Persona => page_sheet(ui, |ui| self.persona_page(ui)),
                        Page::Look => page_sheet(ui, |ui| self.look_page(ui)),
                        Page::Connections => page_sheet(ui, |ui| self.connections_page(ui)),
                        Page::Workbench => self.workbench_page(ui),
                        Page::Settings => self.settings_page(ui),
                        Page::About => page_sheet(ui, |ui| self.about_page(ui)),
                    });
                ui.separator();
                // 消息输入栏（仅消息页）
                if self.page == Page::Messages {
                    // 会话选择器：点选发送目标（群名优先显示）
                    if !self.sessions.is_empty() {
                        let sessions = self.sessions.clone();
                        let eff = self.effective_target();
                        let mut pick = None;
                        ui.row().w_fill().px(16).py(6).gap(6).children(|ui| {
                            ui.text("会话：").text_sm().muted();
                            // 会话多了放不下时横向滚动：滚轮悬停即可左右翻，
                            // 最近活跃的排最左，不撑爆窗口
                            ui.scroll().flex_row().w_fill().gap(6).children(|ui| {
                                for (mt, id) in sessions {
                                    let label = self.session_label(mt, id);
                                    let mut btn = ui.button(label);
                                    if eff == Some((mt, id)) {
                                        btn = btn.primary();
                                    }
                                    if btn.clicked() {
                                        pick = Some((mt, id));
                                    }
                                }
                            });
                        });
                        if let Some(p) = pick {
                            // 保留消息真实入场时间，切换会话只淡入一次。
                            if self.sel_target != Some(p) {
                                if !self.look.reduce_motion && self.page_reveal.t0.is_none() {
                                    self.page_reveal.replay();
                                }
                                ui.request_repaint();
                                self.msg_scroll.jump_to_bottom();
                            }
                            self.sel_target = Some(p);
                        }
                    }
                    ui.row().w_fill().px(16).py(10).gap(8).children(|ui| {
                        ui.text(format!("→ {}", self.target_label()))
                            .text_sm()
                            .muted();
                        let submitted = ui
                            .text_input(&mut self.draft)
                            .placeholder("输入消息，回车发送…")
                            .submitted();
                        // 选图发送：对话框是异步的，结果下一帧从 file_dialog_result 取
                        if ui.button("图片").clicked() {
                            ui.show_file_dialog(
                                "send-image",
                                cpui::FileDialog::open_file()
                                    .title("选择要发送的图片")
                                    .filter("图片", &["png", "jpg", "jpeg", "gif", "webp", "bmp"]),
                            );
                        }
                        let picked: Vec<std::path::PathBuf> = ui
                            .file_dialog_result("send-image")
                            .map(|v| v.to_vec())
                            .unwrap_or_default();
                        for p in picked {
                            if let Some((mtype, id)) = self.effective_target() {
                                let path = p.to_string_lossy().to_string();
                                let ok = self.enqueue_segs(
                                    mtype,
                                    id,
                                    &vec![Segment::Image(path.clone())],
                                );
                                self.push_msg(Msg {
                                    from: "我".into(),
                                    time: "现在".into(),
                                    text: if ok {
                                        "[图片]".to_string()
                                    } else {
                                        "[图片]  （未发送：尚未连接）".to_string()
                                    },
                                    images: vec![path],
                                    mine: true,
                                    sess: Some((mtype, id)),
                                    born: std::time::Instant::now(),
                                });
                            }
                        }
                        if ui.button("发送").primary().clicked() || submitted {
                            let text = self.draft.trim().to_string();
                            if text.is_empty() {
                                return;
                            }
                            // 贴的是本地图片路径就按图片发（轻量入口，省一个文件对话框）
                            let is_img = looks_like_image(&text);
                            let segs: OutMsg = if is_img {
                                vec![Segment::Image(text.clone())]
                            } else {
                                vec![Segment::text(text.clone())]
                            };
                            let sent = match self.effective_target() {
                                Some((mtype, id)) => {
                                    let ok = self.enqueue_segs(mtype, id, &segs);
                                    // 自己发出的消息也走插件流水线（命令 / 统计等）
                                    let outs = self.host.on_message(
                                        &MsgCtx {
                                            mtype,
                                            id,
                                            uid: 0,
                                            name: "我".into(),
                                            self_id: 0,
                                            mine: true,
                                            at_me: false,
                                            ats: vec![],
                                            images: vec![],
                                            card: String::new(),
                                            msg_id: String::new(),
                                        },
                                        &text,
                                    );
                                    self.dispatch_outs(mtype, id, outs, "插件");
                                    ok
                                }
                                None => false,
                            };
                            let shown = if is_img {
                                if sent {
                                    "[图片]".to_string()
                                } else {
                                    "[图片]  （未发送：尚未连接或没有会话目标）".to_string()
                                }
                            } else if sent {
                                text.clone()
                            } else {
                                format!("{text}  （未发送：尚未连接或没有会话目标）")
                            };
                            self.push_msg(Msg {
                                from: "我".into(),
                                time: "现在".into(),
                                text: shown,
                                images: if is_img { vec![text] } else { Vec::new() },
                                mine: true,
                                sess: self.effective_target(),
                                born: std::time::Instant::now(),
                            });
                            self.draft.clear();
                        }
                    });
                }
            });
        });
        // 插件设置弹窗：应用内模态，浮在所有页面之上
        self.plugin_settings_dialog(ui);
        // 启动器浮层（Ctrl+K / 全局热键），比弹窗再高一层
        self.launcher_overlay(ui);
    }
}

/// 弹窗右栏的「命令」区：逐条开关 / 冷却覆盖 / 自定义别名。返回是否有改动。
pub(crate) fn cmd_section(ui: &mut Ui<'_>, cmds: &mut [CmdEdit]) -> bool {
    if cmds.is_empty() {
        return false;
    }
    let mut changed = false;
    ui.separator();
    ui.row().w_fill().children(|ui| {
        ui.text("命令").font_bold().text_sm();
        ui.spacer();
        ui.text(format!("{} 条", cmds.len())).text_sm().muted();
    });
    ui.text("关掉后这条命令不响应；冷却留空用默认值；别名用逗号分隔。")
        .text_sm()
        .muted();
    for e in cmds.iter_mut() {
        let tip = if e.default_cd == 0 {
            "秒（默认不限）".to_string()
        } else {
            format!("秒（默认 {}）", e.default_cd)
        };
        // 内置别名放进占位符：输入框空着也能看见已经认哪些叫法
        let ph = if e.aliases.is_empty() {
            "额外别名".to_string()
        } else {
            format!("内置 {}", e.aliases.join(","))
        };
        ui.column().w_fill().gap(5).children(|ui| {
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text(format!("/{}", e.name)).text_sm().font_bold();
                ui.text(e.desc).text_sm().muted();
                ui.spacer();
                if ui.switch(&mut e.on, "").changed() {
                    changed = true;
                }
            });
            ui.row().w_fill().gap(6).children(|ui| {
                ui.text("冷却").text_sm().muted();
                if ui.text_input(&mut e.cd).w(64).changed() {
                    changed = true;
                }
                ui.text(tip.as_str()).text_sm().muted();
                ui.spacer();
                ui.text("别名").text_sm().muted();
                if ui
                    .text_input(&mut e.alias)
                    .placeholder(ph.as_str())
                    .w(150)
                    .changed()
                {
                    changed = true;
                }
            });
        });
    }
    changed
}

/// 退出原因落盘：真机上 app 会在 QQ 登录后无声消失，控制台没有 stderr。
/// 这个守卫至少能区分「main 正常返回 / 窗口关闭」和「进程被杀 / 崩溃」。
struct ExitLog;

impl Drop for ExitLog {
    fn drop(&mut self) {
        append_exit("main 返回（窗口关闭或 UI 循环结束）");
    }
}

fn append_exit(msg: &str) {
    use std::io::Write;
    let path = util::app_dir().join("rustqq-exit.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(
            f,
            "{} {}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            msg
        );
    }
}

fn main() -> Result<(), cpui::Error> {
    let _exit = ExitLog;
    std::panic::set_hook(Box::new(|info| append_exit(&format!("panic: {info}"))));
    let mut app = OpenQq::mock();
    logs::log("[启动] RustQQ 开始运行");
    if let Err(e) = load_settings(&mut app) {
        app.status = e;
    }
    // 上次异常退出可能留下内置协议端进程；先清掉，避免端口被“复用”后切不掉。
    runtime::kill_orphans();
    // 路径 / 参数自动检测；用户不需要在界面上填 exe 和 args。
    // 内置的 NapCat / SnowLuma 首次要先解压，后台线程先跑起来，别卡住首屏。
    runtime::prefetch();
    app.autodetect_services();
    // 上次选的是外置 / 直连：启动时自动把链路接起来；原生模式不动。
    let saved_mode = app.svc.cfg.mode;
    if saved_mode != services::Mode::Native {
        app.apply_mode(saved_mode);
    }
    // 测试入口：设置 RUSTQQ_WS_URL 时启动即自动连接
    if let Some(url) = util::env_str("WS_URL") {
        app.ws_url = url;
        app.ws_token = util::env_str("WS_TOKEN").unwrap_or_default();
        app.pending_connect = true;
    }
    // 测试入口：设置 RUSTQQ_ONEBOT_ADDR=127.0.0.1:6700 时起 OneBot v11 服务；
    // 服务端自带独立发送泵，出站 action 不再依赖 UI 帧。
    if let Some(st) = onebot::start_from_env() {
        st.attach_transport(app.tx.clone());
    }
    // 测试入口：RUSTQQ_PAGE 指定启动页面（messages / events / plugins / …）
    match util::env_str("PAGE").as_deref() {
        Some("events") | Some("logs") => app.page = Page::Events,
        Some("plugins") => app.page = Page::Plugins,
        Some("persona") => app.page = Page::Persona,
        Some("look") => app.page = Page::Look,
        Some("connections") => app.page = Page::Connections,
        Some("settings") => app.page = Page::Settings,
        Some("workbench") => app.page = Page::Workbench,
        Some("about") => app.page = Page::About,
        _ => {}
    }
    // 测试入口：工作台的四个标签（info / monitor / launcher / sub）
    match util::env_str("WB").as_deref() {
        Some("monitor") => app.wb.tab = workbench::Tab::Monitor,
        Some("launcher") => app.wb.tab = workbench::Tab::Launcher,
        Some("sub") => app.wb.tab = workbench::Tab::Sub,
        _ => {}
    }
    // 测试入口：信息台直接选中某个性能组件（cpu / memory / disk / network / host）
    if let Some(pane) = util::env_str("PERF") {
        app.wb.info_pane = match pane.as_str() {
            "memory" => workbench::PerfPane::Memory,
            "disk" => workbench::PerfPane::Disk,
            "network" => workbench::PerfPane::Network,
            "host" => workbench::PerfPane::Host,
            _ => workbench::PerfPane::Cpu,
        };
    }
    if util::env_os("LAUNCHER").is_some() {
        app.page = Page::Workbench;
        app.wb.open_launcher();
    }
    // 测试入口：直接载入字幕/音频样本
    if let Some(p) = util::env_os("SUB_SRT") {
        if let Ok(d) = subtitle::Doc::load(&std::path::PathBuf::from(p)) {
            app.wb.sub_cursor = d.cues.first().map(|c| c.start).unwrap_or(0.0);
            app.wb.sub_sel = if d.cues.is_empty() { None } else { Some(0) };
            app.wb.sub_doc = d;
        }
    }
    if let Some(p) = util::env_os("SUB_AUDIO") {
        let p = std::path::PathBuf::from(p);
        app.wb.sub_wave = subtitle::load_wave(&p).unwrap_or_default();
        app.wb.player = audio::Player::open(&p).ok();
    }
    // 测试入口：RUSTQQ_DEMO_SETTINGS=1 打开第一个插件；也可以传插件 id（截图/回归用）
    if let Some(sel) = util::env_str("DEMO_SETTINGS") {
        if !app.host.plugins.is_empty() {
            app.page = Page::Plugins;
            let idx = app
                .host
                .plugins
                .iter()
                .position(|p| p.id() == sel)
                .unwrap_or(0);
            app.plugin_sel = Some(idx);
            app.load_scope(idx);
            app.pwin_open = true;
            // 演示用假群：真实启动时会话列表由收到的消息填充，这里补两个方便看按群配置
            if app.sessions.is_empty() {
                app.sessions = vec![("group", 20002), ("group", 20003)];
                app.names.insert(("group", 20002), "测试群".into());
                app.names.insert(("group", 20003), "开发群".into());
            }
        }
    }
    // 窗口图标（标题栏/任务栏）：256x256 RGBA 由 tools/make-icon.ps1 从源图生成
    let icon = cpui::Bitmap::from_rgba(
        256,
        256,
        include_bytes!("../assets/icon-256.rgba").as_slice(),
    )
    .expect("icon rgba");
    // 窗口位置：优先用上次关闭时的位置；首次启动居中，避免每次由系统随手摆放。
    let start_pos = app
        .window_pos
        .or_else(|| window_state::default_position(960.0, 640.0));
    if let Some(pos) = start_pos {
        app.window_pos = Some(pos);
    }
    let mut options = Options::new("RustQQ").size(960, 640).icon(icon);
    if let Some((x, y)) = start_pos {
        options = options.position(x, y);
    }
    cpui::run(options, app)
}

#[cfg(test)]
mod wake_tests {
    use super::*;

    #[test]
    fn navigation_distance_and_progress_are_bounded() {
        let mut a = Anim::default();
        a.to(36.0);
        let short = a.nav_duration();
        a.to(320.0);
        let long = a.nav_duration();
        assert!(short < long && long <= 0.230);
        let now = std::time::Instant::now();
        let mut last = 0.0;
        for ms in 0..=240 {
            let (v, _) = a.sample(now + std::time::Duration::from_millis(ms), long);
            assert!(v >= last && v <= 320.0);
            if ms == 17 { assert!(v < 40.0); }
            last = v;
        }
        assert_eq!(last, 320.0);
    }

    #[test]
    fn motion_retargets_without_a_jump_and_reduced_motion_settles() {
        let mut anim = Anim::default();
        anim.snap(30.);
        let now = std::time::Instant::now();
        anim.to(180.);
        assert_eq!(anim.sample(now, 0.2), (30., true));
        let mid = now + std::time::Duration::from_millis(80);
        let (y, moving) = anim.sample(mid, 0.2);
        assert!(moving && y > 30. && y < 180.);
        anim.to(60.);
        assert_eq!(anim.sample(mid, 0.2), (y, true));
        assert_eq!(anim.step(true), (60., false));
        assert_eq!(anim.step(false), (60., false));
    }

    #[test]
    fn ws_slot_is_not_a_connection() {
        let mut app = OpenQq::mock();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.tx.attach_ws(tx);
        assert!(!app.link_ready());
        app.ws_connected = true;
        assert!(app.link_ready());
        app.tx.shutdown_ws();
        assert!(!app.link_ready());
    }

    #[test]
    fn settings_flush_preserves_latest_and_invalid_files() {
        let path = std::env::temp_dir().join(format!("rustqq-pos-{}.json", std::process::id()));
        for n in 0..10 {
            util::write_file_async(path.clone(), format!(r#"{{"n":{n}}}"#));
        }
        assert!(util::flush_writes());
        update_position(path.clone(), 1., 2.);
        let read = || std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&read()).unwrap()["n"],
            9
        );
        std::fs::write(&path, "{").unwrap();
        update_position(path.clone(), 1., 2.);
        assert_eq!(read(), "{");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn 首次启动默认不拉起qq() {
        let app = OpenQq::mock();
        assert!(!app.qq_auto_attach);
        assert!(!app.pending_attach);
    }

    #[test]
    fn 群聊只认真正的at() {
        // 真 @ 了机器人：回
        assert!(OpenQq::group_wake(true, false, "大肥鱼", "随便说点"));
        // 没 @ 机器人，只是消息里有 [CQ:at（@ 的别人）：不回
        assert!(!OpenQq::group_wake(
            false,
            false,
            "大肥鱼",
            "[CQ:at,qq=123] 你好"
        ));
        // 喊名字但开关关着：不回
        assert!(!OpenQq::group_wake(false, false, "大肥鱼", "大肥鱼在吗"));
        // 喊名字且开关开着：回
        assert!(OpenQq::group_wake(false, true, "大肥鱼", "大肥鱼在吗"));
        // 人格名为空时不能 contains("") 恒真，否则每条都回
        assert!(!OpenQq::group_wake(false, true, "", "任何话"));
    }

    #[test]
    fn 测试白名单只放过指定会话() {
        let mut app = OpenQq::mock();
        // 关着的时候谁都能发
        assert!(app.send_allowed("group", 123));
        app.test_only = true;
        app.test_uids_text = "30000003".into();
        app.test_groups_text = "20000002".into();
        assert!(app.send_allowed("private", 30000003));
        assert!(app.send_allowed("group", 20000002));
        assert!(!app.send_allowed("private", 20002));
        assert!(!app.send_allowed("group", 20003));
        // 群号不能当 QQ 用，反过来也不行
        assert!(!app.send_allowed("private", 20000002));
        assert!(!app.send_allowed("group", 30000003));
    }

    #[test]
    fn 测试白名单拦截动作() {
        let mut app = OpenQq::mock();
        app.test_only = true;
        app.test_uids_text = "30000003".into();
        app.test_groups_text = "20000002".into();
        let send_group = serde_json::json!({
            "action": "send_msg",
            "params": {"message_type": "group", "group_id": 20000002, "message": []}
        });
        assert!(app.action_allowed(&send_group));
        let send_other = serde_json::json!({
            "action": "send_msg",
            "params": {"message_type": "group", "group_id": 20003, "message": []}
        });
        assert!(!app.action_allowed(&send_other));
        // 禁言带群号：白名单群照常执行，别的群拦下
        let mute = serde_json::json!({"action": "set_group_ban", "params": {"group_id": 20000002}});
        assert!(app.action_allowed(&mute));
        let mute_other =
            serde_json::json!({"action": "set_group_ban", "params": {"group_id": 20003}});
        assert!(!app.action_allowed(&mute_other));
        // 发说说没有目标会话，测试期一律拦
        let qzone = serde_json::json!({"action": "qzone_publish", "params": {"content": "hi"}});
        assert!(!app.action_allowed(&qzone));
    }
}
