//! 插件框架 v2：
//! - 消息段模型 `Segment`（文本 / @ / 图片），发送走统一的 `Out` 动作枚举
//! - 命令框架：`/命令 参数`，别名、冷却、帮助自动注册
//! - 事件钩子：on_message / on_event / on_command
//! - 每插件独立存储：`data/<插件id>.json`（走 util::write_file_async 原子写）
//! - 每群单独开关（off_groups）
//!
//! 插件本体在 builtin.rs / social.rs；其余模块保留但暂不注册。

mod builtin;
mod config;
mod decl;
mod draw;
mod media;
mod memory;
mod net;
mod official_alert;
mod official_bot;
mod postcard;
mod qq_idle;
mod rss;
mod social;
mod sub;
mod vacation;

pub use builtin::*;
pub use config::*;
pub use decl::*;
pub use memory::Memory;
pub use official_alert::OfficialAlert;
pub use postcard::Postcard;
pub use qq_idle::QqIdleFallback;
pub use social::*;
pub use vacation::Vacation;

use crate::util;
use cpui::Ui;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

// ---------------- 消息段 ----------------

/// 出站消息段。发送时桥接走 JSON 段数组，OneBot WS 走 CQ 码字符串。
#[derive(Debug, Clone)]
pub enum Segment {
    Text(String),
    /// @某人；-1 表示 @全体
    At(i64),
    /// 本地图片路径
    Image(String),
}

pub type OutMsg = Vec<Segment>;

impl Segment {
    pub fn text(s: impl Into<String>) -> Segment {
        Segment::Text(s.into())
    }
}

/// 把消息段拼成界面可读文本。
pub fn segs_display(segs: &OutMsg) -> String {
    let mut out = String::new();
    for s in segs {
        match s {
            Segment::Text(t) => out.push_str(t),
            Segment::At(q) => {
                if *q == -1 {
                    out.push_str("[@全体]");
                } else {
                    out.push_str(&format!("[@{q}]"));
                }
            }
            Segment::Image(_) => out.push_str("[图片]"),
        }
    }
    out
}

/// 插件返回的动作。主界面按类型分发：文本直接发、动作走桥接 / WS、
/// 大模型和耗时活（网络 / 渲染）进后台线程。
pub enum Out {
    /// 发一条消息
    Msg(OutMsg),
    /// 直接下发 OneBot 动作（禁言 / 撤回 / 踢人…）
    Action {
        request: Value,
        /// 动作回执：成功 / 失败都往这个会话回一条；None 表示只进事件流
        reply: Option<(&'static str, i64, String)>,
    },
    /// 交给大模型按 system 提示词生成回复（翻译等）
    Llm {
        label: String,
        system: String,
        user: String,
    },
    /// 后台任务：网络请求、图片渲染等。完成后再回一条消息
    Task {
        label: String,
        job: Box<dyn FnOnce() -> Result<Out, String> + Send>,
    },
    /// 一组输出：后台任务完成后可以同时回群消息、发空间动作。
    Batch(Vec<Out>),
}

impl Out {
    pub fn text(s: impl Into<String>) -> Out {
        Out::Msg(vec![Segment::text(s)])
    }
    pub fn image(path: impl Into<String>) -> Out {
        Out::Msg(vec![Segment::Image(path.into())])
    }
}

// ---------------- 上下文 ----------------

/// 一条消息的上下文。
pub struct MsgCtx {
    /// "group" 或 "private"
    pub mtype: &'static str,
    /// 群号或 QQ 号
    pub id: i64,
    /// 发送者 QQ 号
    pub uid: i64,
    /// 发送者昵称 / 群名片
    pub name: String,
    /// 本机 QQ 号
    pub self_id: i64,
    /// 是不是自己发的（本机账号）
    pub mine: bool,
    /// 有没有 @机器人
    pub at_me: bool,
    /// 消息里带的 @目标（QQ 号），不含全体
    pub ats: Vec<i64>,
    /// 消息里的图片（本地路径或 URL）
    pub images: Vec<String>,
    /// 合并转发卡片的原始 ARK JSON（`elementType: 10` + `com.tencent.multimsg`）；
    /// 非卡片消息为空串。留给以后需要处理卡片消息的插件用。
    #[allow(dead_code)]
    pub card: String,
    /// 消息 id（撤回用）
    pub msg_id: String,
}

/// 命令分发时给插件的宿主视图（帮助菜单 / 最近图片 / 通道类型）。
pub struct HostView<'a> {
    /// 全部已注册命令
    pub cmds: &'a [CmdEntry],
    /// 本会话最近一张图片（表情包取底图用）
    pub last_image: Option<&'a str>,
    /// 通道："bridge" / "ws" / ""（未连接）
    pub chan: &'static str,
}

// ---------------- 命令 ----------------

/// 命令声明。全 'static，注册表可以直接借引用。
pub struct Cmd {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    /// 用法提示，如 "/签到"
    pub usage: &'static str,
    pub desc: &'static str,
    /// 同人同会话冷却秒数
    pub cooldown: u64,
}

impl Cmd {
    pub fn matches(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
            || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(name))
    }
}

pub struct CmdEntry {
    pub plugin: &'static str,
    pub cmd: &'static Cmd,
    /// 所属插件版本（帮助页可选择性显示）
    pub version: &'static str,
}

// ---------------- 插件 ----------------

pub trait Plugin {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn version(&self) -> &'static str;
    fn desc(&self) -> &'static str;
    /// 卡片角标字符
    fn mark(&self) -> &'static str {
        "插"
    }
    fn enabled(&self) -> bool;
    fn set_enabled(&mut self, on: bool);
    /// 第一次装 / 还没落盘时的默认开关。新插件可以默认关。
    fn default_enabled(&self) -> bool {
        true
    }
    fn commands(&self) -> &'static [Cmd] {
        &[]
    }
    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, _args: &str, _view: &HostView) -> Vec<Out> {
        vec![]
    }
    fn on_message(&mut self, _ctx: &MsgCtx, _text: &str) -> Vec<Out> {
        vec![]
    }
    /// 命令拦截：返回 Some 就吞掉这条命令；空 vec 表示静默拦截。
    /// 旅游假期用它把 `/旅游` 以外的命令全部挡下。
    fn intercept_command(
        &mut self,
        _ctx: &MsgCtx,
        _name: &str,
        _args: &str,
    ) -> Option<Vec<Out>> {
        None
    }
    fn on_event(&mut self, _kind: &str, _detail: &str) -> Vec<Out> {
        vec![]
    }
    /// 定时心跳（主循环约每 5 秒调一次）。返回 (目标群号, 动作)，由主界面直接发到该群。
    /// 耗时的网络活别在这里做，包成 Out::PushTask 丢后台。
    fn on_tick(&mut self) -> Vec<(i64, Out)> {
        vec![]
    }
    /// 后台脉搏：不管有没有连上 QQ 都会跳，给"输入源"抓取用。
    /// 这里只该做"准备数据"（丢后台线程），要发出去的消息仍然走 `on_tick`。
    fn on_heartbeat(&mut self) {}
    /// 卡片上的一行状态（官方告警 / 应急通道这类需要告诉用户“现在能不能用”的插件覆盖）。
    fn status_text(&self) -> String {
        String::new()
    }
    /// 给大模型补一段背景（长期记忆）。None = 不插手这次对话。
    fn memory_hint(&self, _mtype: &str, _id: i64, _query: &str) -> Option<String> {
        None
    }
    /// 可配置项声明：设置弹窗按它自动出表单。
    fn fields(&self) -> &'static [Field] {
        &[]
    }
    /// 配置值容器。
    #[allow(dead_code)] // 读的一方直接用插件自己的 cfg 字段，这里留着是为了框架接口完整
    fn cfg(&self) -> &Cfg;
    fn cfg_mut(&mut self) -> &mut Cfg;
    /// 通用表单画不了的复杂结构（规则列表之类），自己补一段。
    fn extra_ui(&mut self, _ui: &mut Ui<'_>) {}
    /// 配置改没改（决定要不要落盘 plugins.json）
    fn take_dirty(&mut self) -> bool {
        false
    }
    fn save(&self) -> Value {
        Value::Null
    }
    fn load(&mut self, _v: &Value) {}

    /// 恢复默认配置。有列表结构的插件覆盖它，把条目也清掉。
    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
    }
}

/// 每插件独立存储：`<app>/data/<id>.json`。
pub fn data_path(id: &str) -> PathBuf {
    util::app_dir().join("data").join(format!("{id}.json"))
}

pub fn load_data(id: &str) -> Option<Value> {
    let text = std::fs::read_to_string(data_path(id)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_data(id: &str, v: &Value) {
    util::write_file_async(data_path(id), v.to_string());
}

// ---------------- 宿主 ----------------

/// 解析 "/命令 参数"。返回 (命令名, 参数)。
pub fn parse_command(text: &str) -> Option<(&str, &str)> {
    let body = text.trim().strip_prefix('/')?;
    let body = body.trim_start();
    let (name, rest) = match body.find(char::is_whitespace) {
        Some(i) => (&body[..i], body[i..].trim()),
        None => (body, ""),
    };
    if name.is_empty() {
        None
    } else {
        Some((name, rest))
    }
}

pub struct PluginHost {
    pub plugins: Vec<Box<dyn Plugin>>,
    /// 配置解析失败提示（界面状态栏显示一次）
    pub load_error: Option<String>,
    registry: Vec<CmdEntry>,
    /// 命令冷却：(会话, 发送者, 命令) → 上次时间
    cooldowns: HashMap<(String, i64, String), std::time::Instant>,
    /// 每群单独开关：插件 id → 停用的群号
    pub off_groups: HashMap<String, Vec<i64>>,
    /// 每会话最近一张图片（表情包取底图）
    last_images: HashMap<(&'static str, i64), String>,
    /// 当前通道："bridge" / "ws" / ""（由主界面每帧同步）
    chan: &'static str,
    path: PathBuf,
    dirty: bool,
    /// 有插件的配置值被改过：下次落盘把所有插件数据重写一遍（配置就在里面）
    cfg_touched: bool,
}

impl Default for PluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost {
    pub fn new() -> PluginHost {
        let mut host = Self::bare();
        host.load();
        host
    }

    /// 只装内置插件和默认值，不碰磁盘（测试用）。
    pub fn bare() -> PluginHost {
        // 内置插件只保留这三个；其余模块代码还在，先不注册，等单独修稳再放回。
        // 记忆插件（memory）已改成本地 JSON 存储 + 插件设置里可看可删，放回来了。
        let mut plugins: Vec<Box<dyn Plugin>> = vec![
            Box::new(KeywordReply::default()),
            Box::new(ProfileLike::default()),
            Box::new(QzonePost::default()),
            Box::new(OfficialAlert::default()),
            Box::new(QqIdleFallback::default()),
            Box::new(Memory::default()),
            Box::new(Postcard::default()),
            Box::new(Vacation::default()),
        ];
        // 每个插件的配置先补齐默认值，后面 load 再用落盘值覆盖
        for p in &mut plugins {
            let fields = p.fields();
            p.cfg_mut().ensure(fields);
        }
        let mut registry: Vec<CmdEntry> = Vec::new();
        for p in &plugins {
            for cmd in p.commands() {
                registry.push(CmdEntry {
                    plugin: p.name(),
                    cmd,
                    version: p.version(),
                });
            }
        }
        let host = PluginHost {
            plugins,
            load_error: None,
            registry,
            cooldowns: HashMap::new(),
            off_groups: HashMap::new(),
            last_images: HashMap::new(),
            chan: "",
            path: util::app_dir().join("plugins.json"),
            dirty: false,
            cfg_touched: false,
        };
        host
    }

    /// 导入的声明式插件存放目录：`<app>/data/plugins/<id>.json`。
    pub fn decl_dir() -> PathBuf {
        util::app_dir().join("data").join("plugins")
    }

    /// 重建命令注册表（插件列表变动后必须调用）。
    fn rebuild_registry(&mut self) {
        let mut registry: Vec<CmdEntry> = Vec::new();
        for p in &self.plugins {
            for cmd in p.commands() {
                registry.push(CmdEntry {
                    plugin: p.name(),
                    cmd,
                    version: p.version(),
                });
            }
        }
        self.registry = registry;
    }

    /// 扫 `data/plugins/` 把导入过的插件装回来。坏文件跳过，不影响启动。
    fn load_decl_plugins(&mut self) {
        let dir = Self::decl_dir();
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let is_json = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("json"))
                .unwrap_or(false);
            if !is_json {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            match DeclPlugin::from_json(&text) {
                Ok(p) => {
                    if self.plugins.iter().any(|x| x.id() == p.id()) {
                        continue; // 和内置或已加载的撞 id，跳过
                    }
                    self.plugins.push(Box::new(p));
                }
                Err(e) => eprintln!("声明式插件 {} 解析失败：{e}", path.display()),
            }
        }
    }

    /// 导入一个声明式插件：校验 → 落盘 `data/plugins/<id>.json` → 立刻注册生效。
    /// 返回给界面显示的提示语。
    pub fn install_decl(&mut self, text: &str) -> Result<String, String> {
        let plugin = DeclPlugin::from_json(text)?;
        let id = plugin.id().to_string();
        let name = plugin.name().to_string();
        if self.plugins.iter().any(|p| p.id() == id) {
            return Err(format!("插件 id「{id}」已经存在，换个 id 再导入"));
        }
        let dir = Self::decl_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("建插件目录失败：{e}"))?;
        let dest = dir.join(format!("{id}.json"));
        std::fs::write(&dest, text).map_err(|e| format!("写插件文件失败：{e}"))?;
        let cmds = plugin.commands().len();
        self.plugins.push(Box::new(plugin));
        self.rebuild_registry();
        self.dirty = true;
        self.save_if_dirty();
        Ok(format!("已导入「{name}」（{cmds} 个命令）"))
    }

    /// 删掉一个导入的插件：移出内存 + 删文件。
    #[allow(dead_code)] // 界面上的移除入口还没接，先留着
    pub fn remove_decl(&mut self, id: &str) -> Result<(), String> {
        if !Self::decl_dir().join(format!("{id}.json")).exists() {
            return Err("只能移除导入的插件".into());
        }
        self.plugins.retain(|p| p.id() != id);
        self.rebuild_registry();
        let _ = std::fs::remove_file(Self::decl_dir().join(format!("{id}.json")));
        self.dirty = true;
        self.save_if_dirty();
        Ok(())
    }

    /// 主界面同步当前通道（"bridge" / "ws" / ""）。
    pub fn set_chan(&mut self, chan: &'static str) {
        self.chan = chan;
    }

    /// 标记配置已改（作用域等宿主侧配置），下次 save_if_dirty 落盘。
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// 某个插件的配置值改了：插件数据文件（含配置）下次一起重写。
    pub fn mark_cfg_dirty(&mut self) {
        self.cfg_touched = true;
    }

    fn scope_ok(&self, plugin_id: &str, mtype: &'static str, id: i64) -> bool {
        if mtype != "group" {
            return true;
        }
        !self
            .off_groups
            .get(plugin_id)
            .map(|g| g.contains(&id))
            .unwrap_or(false)
    }

    /// 定时心跳：收集各插件要推到群里的动作（订阅推送之类）。
    pub fn tick(&mut self) -> Vec<(i64, Out)> {
        let mut outs = Vec::new();
        for p in &mut self.plugins {
            if !p.enabled() {
                continue;
            }
            p.cfg_mut().set_group(0);
            outs.extend(p.on_tick());
        }
        outs
    }

    /// 后台脉搏：不要求连接，给输入源抓取/整理用。
    pub fn heartbeat(&mut self) {
        for p in &mut self.plugins {
            if !p.enabled() {
                continue;
            }
            p.cfg_mut().set_group(0);
            p.on_heartbeat();
        }
    }

    /// 长期记忆：把相关记忆拼成一段背景，交给大模型。
    pub fn memory_hint(&self, mtype: &str, id: i64, query: &str) -> Option<String> {
        let p = self
            .plugins
            .iter()
            .find(|p| p.id() == "memory" && p.enabled())?;
        p.memory_hint(mtype, id, query)
    }

    /// 消息流水线入口：命令优先，其余交给各插件 on_message。
    pub fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        // 记录本会话最近图片（表情包 / 后续插件取底图）
        if let Some(img) = ctx.images.last() {
            self.last_images.insert((ctx.mtype, ctx.id), img.clone());
        }
        // 所有插件统一切到这条消息的群视角：读配置先看本群覆盖
        let g = if ctx.mtype == "group" { ctx.id } else { 0 };
        for p in &mut self.plugins {
            p.cfg_mut().set_group(g);
        }
        if let Some((name, args)) = parse_command(text) {
            // 先让插件有机会拦命令（假期模式会把 /旅游 以外的命令全部挡下）
            for i in 0..self.plugins.len() {
                let enabled = self.plugins[i].enabled();
                let pid = self.plugins[i].id();
                if !enabled || !self.scope_ok(pid, ctx.mtype, ctx.id) {
                    continue;
                }
                if let Some(outs) = self.plugins[i].intercept_command(ctx, name, args) {
                    return outs;
                }
            }
            // 找命中的命令：先按声明（名字 + 静态别名），再按插件里配的自定义别名
            let mut hit: Option<(usize, &'static Cmd)> = None;
            if let Some(e) = self.registry.iter().find(|e| e.cmd.matches(name)) {
                if let Some(i) = self.plugins.iter().position(|p| p.name() == e.plugin) {
                    hit = Some((i, e.cmd));
                }
            }
            if hit.is_none() {
                for (i, p) in self.plugins.iter().enumerate() {
                    let Some(cn) = p.cfg().cmd_alias_hit(name) else {
                        continue;
                    };
                    if let Some(c) = p.commands().iter().find(|c| c.name == cn) {
                        hit = Some((i, c));
                        break;
                    }
                }
            }
            let Some((idx, cmd)) = hit else {
                // 以 / 开头就是奔着命令来的，未知命令都给提示（否则会悄无声息掉进闲聊）
                return vec![Out::text(format!(
                    "没有 /{name} 这个命令，发送 /help 看看有哪些"
                ))];
            };
            if !self.plugins[idx].enabled()
                || !self.scope_ok(self.plugins[idx].id(), ctx.mtype, ctx.id)
            {
                return vec![];
            }
            // 单条命令的开关 / 冷却覆盖
            let ov = self.plugins[idx].cfg().cmd_ov(cmd.name);
            if !ov.on {
                return vec![];
            }
            let cooldown = ov.cd.unwrap_or(cmd.cooldown);
            if cooldown > 0 {
                let key = (
                    format!("{}:{}", ctx.mtype, ctx.id),
                    ctx.uid,
                    cmd.name.to_string(),
                );
                if let Some(last) = self.cooldowns.get(&key) {
                    if last.elapsed().as_secs() < cooldown {
                        return vec![];
                    }
                }
                self.cooldowns.insert(key, std::time::Instant::now());
                if self.cooldowns.len() > 4096 {
                    self.cooldowns.retain(|_, v| v.elapsed().as_secs() < 600);
                }
            }
            let last_image = self.last_images.get(&(ctx.mtype, ctx.id)).cloned();
            let view = HostView {
                cmds: &self.registry,
                last_image: last_image.as_deref(),
                chan: self.chan,
            };
            // 群视角：命令读配置时先看这个群有没有覆盖
            return self.plugins[idx].on_command(ctx, cmd.name, args, &view);
        }
        // 非命令：各插件流水线
        let mut outs = Vec::new();
        for i in 0..self.plugins.len() {
            let (enabled, pid) = {
                let p = &self.plugins[i];
                (p.enabled(), p.id())
            };
            if !enabled || !self.scope_ok(pid, ctx.mtype, ctx.id) {
                continue;
            }
            outs.extend(self.plugins[i].on_message(ctx, text));
        }
        outs
    }

    pub fn on_event(&mut self, kind: &str, detail: &str) -> Vec<Out> {
        let mut outs = Vec::new();
        for p in &mut self.plugins {
            if !p.enabled() {
                continue;
            }
            // 事件没有固定会话，按全局读，别留着上一条消息的群
            p.cfg_mut().set_group(0);
            outs.extend(p.on_event(kind, detail));
        }
        outs
    }

    /// 落盘：每插件的配置 / 数据独立写 `data/<id>.json`；
    /// plugins.json 只留启用状态与每群开关。
    pub fn save_if_dirty(&mut self) {
        let all_cfg = self.cfg_touched;
        self.cfg_touched = false;
        for i in 0..self.plugins.len() {
            // 注意先算 take_dirty，短路会把它跳过
            let struct_dirty = self.plugins[i].take_dirty();
            if struct_dirty || all_cfg {
                let id = self.plugins[i].id();
                save_data(id, &self.plugins[i].save());
            }
        }
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let mut plugins = serde_json::Map::new();
        for p in &self.plugins {
            plugins.insert(
                p.id().to_string(),
                serde_json::json!({"enabled": p.enabled()}),
            );
        }
        let doc = serde_json::json!({
            "off_groups": self.off_groups,
            "plugins": plugins,
        });
        util::write_file_async(self.path.clone(), doc.to_string());
    }

    fn load(&mut self) {
        self.load_files();
        // 落盘值都读完了，再补一遍默认（含"存盘是空串"的回落）。
        // 放在外层：load_files 里任何提前 return 都不会跳过这一步。
        for p in &mut self.plugins {
            let fields = p.fields();
            p.cfg_mut().ensure(fields);
        }
    }

    fn load_files(&mut self) {
        // 先补上导入的声明式插件，注册表要跟着重建
        self.load_decl_plugins();
        self.rebuild_registry();
        // 先按插件自己的默认值（新插件可以默认关），持久化配置再按需覆盖
        for p in &mut self.plugins {
            p.set_enabled(p.default_enabled());
        }
        // 每插件独立数据：data/<id>.json（旧版内联在 plugins.json 的 config 也兼容）
        for p in &mut self.plugins {
            if let Some(v) = load_data(p.id()) {
                if !v.is_null() {
                    p.load(&v);
                }
            }
        }
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            self.load_error = Some("plugins.json 解析失败，已用默认配置".into());
            return;
        };
        if let Some(map) = v.get("off_groups").and_then(Value::as_object) {
            for (k, arr) in map {
                let groups = arr
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                self.off_groups.insert(k.clone(), groups);
            }
        }
        // 新格式 {plugins:{id:{enabled,config}}}，兼容旧格式 {id:{enabled}} 直接在顶层
        let map: &Value = v.get("plugins").unwrap_or(&v);
        if let Value::Object(map) = map {
            for p in &mut self.plugins {
                if let Some(pv) = map.get(p.id()) {
                    let enabled = pv.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    p.set_enabled(enabled);
                    // 旧版把 config 内联在这里；新版在 data/<id>.json（上面已读过）
                    if load_data(p.id()).is_none() {
                        if let Some(cfg) = pv.get("config") {
                            if !cfg.is_null() {
                                p.load(cfg);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> MsgCtx {
        MsgCtx {
            mtype: "group",
            id: 100,
            uid: 200,
            name: "tester".into(),
            self_id: 200,
            mine: true,
            at_me: false,
            ats: vec![],
            images: vec![],
            card: String::new(),
            msg_id: "1".into(),
        }
    }

    fn enabled_host() -> PluginHost {
        let mut host = PluginHost::bare();
        for p in &mut host.plugins {
            p.set_enabled(true);
        }
        host
    }

    /// 带指定命令的插件下标。
    fn cmd_plugin(host: &PluginHost, cmd: &str) -> usize {
        let pname = host
            .registry
            .iter()
            .find(|e| e.cmd.name == cmd)
            .map(|e| e.plugin)
            .unwrap_or_else(|| panic!("{cmd} 命令"));
        host.plugins
            .iter()
            .position(|p| p.name() == pname)
            .unwrap_or_else(|| panic!("{cmd} 插件"))
    }

    #[test]
    fn 内置插件清单与版本同步() {
        let host = PluginHost::bare();
        let names: Vec<&str> = host.plugins.iter().map(|p| p.name()).collect();
        assert_eq!(
            names,
            [
                "关键词回复",
                "名片点赞",
                "空间说说",
                "官方机器人告警",
                "QQ 应急通道",
                "长期记忆",
                "旅行明信片",
                "旅游假期"
            ]
        );
    }

    #[test]
    fn 旅游命令已经注册() {
        let host = PluginHost::bare();
        assert!(host.registry.iter().any(|e| e.cmd.name == "旅游"));
    }

    #[test]
    fn 普通群成员能触发命令() {
        let mut host = enabled_host();
        let mut c = ctx();
        c.uid = 201;
        c.mine = false;
        assert!(!host.on_message(&c, "/关键词 列表").is_empty());
    }

    #[test]
    fn 自定义别名能命中命令() {
        let mut host = enabled_host();
        let idx = cmd_plugin(&host, "关键词");
        host.plugins[idx]
            .cfg_mut()
            .set("cmd.关键词.alias", serde_json::json!("kw, 词"));
        assert!(!host.on_message(&ctx(), "/kw").is_empty());
        // 换一个会话，避开上一条命令自己的冷却
        let mut other = ctx();
        other.id = 101;
        assert!(!host.on_message(&other, "/词").is_empty());
    }

    #[test]
    fn 关掉的命令不响应() {
        let mut host = enabled_host();
        let idx = cmd_plugin(&host, "关键词");
        assert!(!host.on_message(&ctx(), "/关键词 列表").is_empty());
        host.plugins[idx]
            .cfg_mut()
            .set("cmd.关键词.on", serde_json::json!(false));
        assert!(host.on_message(&ctx(), "/关键词 列表").is_empty());
    }

    #[test]
    fn 冷却覆盖生效() {
        let mut host = enabled_host();
        let idx = cmd_plugin(&host, "关键词");
        host.plugins[idx]
            .cfg_mut()
            .set("cmd.关键词.cd", serde_json::json!(99));
        assert!(!host.on_message(&ctx(), "/关键词 列表").is_empty());
        // 第二次被自己的 99 秒冷却挡住
        assert!(host.on_message(&ctx(), "/关键词 列表").is_empty());
    }

    #[test]
    fn 群级命令开关只影响这个群() {
        let mut host = enabled_host();
        let idx = cmd_plugin(&host, "关键词");
        // 只在群 100 里关掉关键词
        host.plugins[idx].cfg().set_group(100);
        host.plugins[idx]
            .cfg_mut()
            .set("cmd.关键词.on", serde_json::json!(false));
        host.plugins[idx].cfg().set_group(0);

        let mut g1 = ctx();
        g1.id = 100;
        let mut g2 = ctx();
        g2.id = 200;
        assert!(host.on_message(&g1, "/关键词 列表").is_empty());
        assert!(!host.on_message(&g2, "/关键词 列表").is_empty());
    }

    #[test]
    fn 群级冷却覆盖不串群() {
        let mut host = enabled_host();
        let idx = cmd_plugin(&host, "关键词");
        host.plugins[idx].cfg().set_group(100);
        host.plugins[idx]
            .cfg_mut()
            .set("cmd.关键词.cd", serde_json::json!(99));
        host.plugins[idx].cfg().set_group(0);

        let mut g1 = ctx();
        g1.id = 100;
        let mut g2 = ctx();
        g2.id = 200;
        assert!(!host.on_message(&g1, "/关键词 列表").is_empty());
        assert!(host.on_message(&g1, "/关键词 列表").is_empty());
        // 另一个群不受影响
        assert!(!host.on_message(&g2, "/关键词 列表").is_empty());
    }

    /// 点「停用」后要落盘，重启再读回来还得是停用（否则每次启动全开）。
    #[test]
    fn 启用状态落盘再读回() {
        let dir = std::env::temp_dir().join(format!("rustqq-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("plugins.json");

        let mut host = PluginHost::bare();
        host.path = path.clone();
        host.plugins[0].set_enabled(false);
        host.plugins[1].set_enabled(true);
        host.mark_dirty();
        host.save_if_dirty();
        // 落盘在后台线程，等它写完（最多 2 秒）
        let mut ok = false;
        for _ in 0..200 {
            if path.is_file() {
                ok = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ok, "plugins.json 没写出来");

        let text = std::fs::read_to_string(&path).expect("读 plugins.json");
        let v: Value = serde_json::from_str(&text).expect("解析 plugins.json");
        let id = host.plugins[0].id();
        assert_eq!(v["plugins"][id]["enabled"], Value::Bool(false));

        // 模拟下次启动：同目录新建一个 host 再加载
        let mut next = PluginHost::bare();
        next.path = path.clone();
        next.load_files();
        assert!(!next.plugins[0].enabled(), "重启后又被打开了");
        // 存的是启用就还是启用
        assert!(next.plugins[1].enabled());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
