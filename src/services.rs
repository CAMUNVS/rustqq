//! 外部服务编排：NapCat / SnowLuma / AstrBot 的进程托管。
//!
//! 这一层只做“控制面”：选可执行文件、起停进程、抓日志、开 WebUI。
//! 消息协议不在这里，NapCat / SnowLuma 仍按各自的 OneBot v11 配置工作。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// AstrBot 首次初始化 WebUI 时使用的固定密码。
///
/// 只在 AstrBot 还没有 `data/cmd_config.json` 里的可用密码时生效；
/// 已经初始化过的实例不会被这个环境变量覆盖，用户改过的密码也不会丢。
pub const ASTRBOT_INITIAL_PASSWORD: &str = "RustQQ-2026";
const ASTRBOT_INITIAL_PASSWORD_ENV: &str = "ASTRBOT_DASHBOARD_INITIAL_PASSWORD";

/// 三种运行模式。同一个 QQ 账号同一时间只应该跑一种，避免双回。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// RustQQ 自己接 QQ，插件 / 人格自己回。
    #[default]
    Native,
    /// NapCat / SnowLuma 接 QQ，AstrBot 做业务端；RustQQ 只托管进程。
    External,
    /// RustQQ 内置桥接接 QQ，AstrBot 做业务端；RustQQ 充当 OneBot 端。
    Direct,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Native => "原生",
            Mode::External => "外置",
            Mode::Direct => "直连",
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            Mode::Native => "RustQQ 接 QQ，插件与人格自己回复。",
            Mode::External => "NapCat / SnowLuma 接 QQ，AstrBot 回复；RustQQ 只做启动与监控。",
            Mode::Direct => "RustQQ 接 QQ，直接给 AstrBot 当 OneBot 端，不需要额外协议端。",
        }
    }

    /// 非原生模式由外部业务端接管回复，RustQQ 不再自动接话。
    pub fn takeover(self) -> bool {
        !matches!(self, Mode::Native)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Endpoint {
    #[default]
    NapCat,
    SnowLuma,
}

impl Endpoint {
    pub fn name(self) -> &'static str {
        match self {
            Endpoint::NapCat => "NapCat",
            Endpoint::SnowLuma => "SnowLuma",
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Endpoint::NapCat => Kind::NapCat,
            Endpoint::SnowLuma => Kind::SnowLuma,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    NapCat,
    SnowLuma,
    AstrBot,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::NapCat, Kind::SnowLuma, Kind::AstrBot];

    pub fn idx(self) -> usize {
        match self {
            Kind::NapCat => 0,
            Kind::SnowLuma => 1,
            Kind::AstrBot => 2,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::NapCat => "NapCat",
            Kind::SnowLuma => "SnowLuma",
            Kind::AstrBot => "AstrBot",
        }
    }

    pub fn default_webui(self) -> &'static str {
        match self {
            Kind::NapCat => "http://127.0.0.1:6099",
            Kind::SnowLuma => "http://127.0.0.1:5099",
            Kind::AstrBot => "http://127.0.0.1:6185",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceCfg {
    /// 可执行文件（.exe / .bat / .cmd；AstrBot 选 venv 里的 python.exe）
    pub exe: String,
    /// 命令行参数，支持简单引号
    pub args: String,
    /// 工作目录；留空用 exe 所在目录
    pub workdir: String,
    /// WebUI 地址
    pub webui: String,
    /// 内置运行时的环境变量（NAPCAT_WORKDIR / SNOWLUMA_*）。UI 不展示。
    pub env: BTreeMap<String, String>,
}

impl Default for ServiceCfg {
    fn default() -> Self {
        Self {
            exe: String::new(),
            args: String::new(),
            workdir: String::new(),
            webui: String::new(),
            env: BTreeMap::new(),
        }
    }
}

impl ServiceCfg {
    fn for_kind(kind: Kind) -> Self {
        Self {
            webui: kind.default_webui().into(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Configs {
    pub mode: Mode,
    pub endpoint: Endpoint,
    pub napcat: ServiceCfg,
    pub snowluma: ServiceCfg,
    pub astrbot: ServiceCfg,
    /// AstrBot 反向 WebSocket 地址（直连模式）
    pub astrbot_url: String,
    /// AstrBot 反向 WebSocket token
    pub astrbot_token: String,
}

impl Default for Configs {
    fn default() -> Self {
        Self {
            mode: Mode::Native,
            endpoint: Endpoint::NapCat,
            napcat: ServiceCfg::for_kind(Kind::NapCat),
            snowluma: ServiceCfg::for_kind(Kind::SnowLuma),
            astrbot: ServiceCfg::for_kind(Kind::AstrBot),
            astrbot_url: "ws://127.0.0.1:6199/ws".into(),
            astrbot_token: String::new(),
        }
    }
}

impl Configs {
    pub fn svc(&self, kind: Kind) -> &ServiceCfg {
        match kind {
            Kind::NapCat => &self.napcat,
            Kind::SnowLuma => &self.snowluma,
            Kind::AstrBot => &self.astrbot,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Status {
    NotConfigured,
    Stopped,
    Starting,
    Running(u32),
    /// 端口上已有实例（用户自己开的，或上一次 RustQQ 留下的），只复用不托管。
    Reused,
    Stopping,
    Exited(Option<i32>),
    Error(String),
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Status::NotConfigured => "未检测到".into(),
            Status::Stopped => "未启动".into(),
            Status::Starting => "启动中".into(),
            Status::Running(pid) => format!("运行中 · PID {pid}"),
            Status::Reused => "运行中（复用）".into(),
            Status::Stopping => "停止中".into(),
            Status::Exited(Some(code)) => format!("已退出 · code {code}"),
            Status::Exited(None) => "已退出".into(),
            Status::Error(e) => format!("错误：{e}"),
        }
    }

    pub fn running(&self) -> bool {
        matches!(
            self,
            Status::Running(_) | Status::Reused | Status::Starting | Status::Stopping
        )
    }
}

struct Runtime {
    status: Arc<Mutex<Status>>,
    log: Arc<Mutex<VecDeque<String>>>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            status: Arc::new(Mutex::new(Status::NotConfigured)),
            log: Arc::new(Mutex::new(VecDeque::new())),
        }
    }
}

pub struct Manager {
    pub cfg: Configs,
    rt: [Runtime; 3],
    /// 模式切换 / 自动检测的说明；同步镜像到统一日志环。
    notes: VecDeque<String>,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            cfg: Configs::default(),
            rt: std::array::from_fn(|_| Runtime::default()),
            notes: VecDeque::new(),
        }
    }
}

impl Manager {
    pub fn load(&mut self, v: &Value) {
        if let Ok(c) = serde_json::from_value::<Configs>(v.clone()) {
            self.cfg = c;
        }
    }

    /// 自动检测：优先用随包内置的 NapCat / SnowLuma，其次才找用户自己装的。
    /// 只填空字段，不覆盖用户已经填好的自定义路径。
    pub fn autodetect(&mut self, account: &str, astrbot_url: &str, token: &str) -> Vec<String> {
        let mut out = Vec::new();
        let ready = crate::runtime::ready();

        // 内置 NapCat：解压目录在 LocalAppData，升级后路径会带版本号，自动刷新。
        if ready.napcat.is_some()
            && (self.cfg.napcat.exe.trim().is_empty()
                || crate::runtime::is_bundled_path(&self.cfg.napcat.exe))
        {
            match crate::runtime::prepare_napcat(account, astrbot_url, token) {
                Ok(spec) => {
                    let changed = self.cfg.napcat.exe != spec.exe
                        || self.cfg.napcat.args != spec.args
                        || self.cfg.napcat.workdir != spec.workdir;
                    self.cfg.napcat.exe = spec.exe;
                    self.cfg.napcat.args = spec.args;
                    self.cfg.napcat.workdir = spec.workdir;
                    self.cfg.napcat.webui = spec.webui;
                    self.cfg.napcat.env = spec.env;
                    if changed {
                        out.push(format!("NapCat：内置 {}", crate::runtime::NAPCAT_VERSION));
                        for n in spec.notes {
                            self.note(n);
                        }
                    }
                }
                Err(e) => {
                    if self.cfg.napcat.exe.trim().is_empty() {
                        out.push(format!("NapCat：{e}"));
                    }
                }
            }
        }
        if self.cfg.napcat.exe.trim().is_empty()
            && let Some(p) = find_program(
                &napcat_dirs(),
                &[
                    "NapCatWinBootMain.exe",
                    "NapCatWinBootMain.bat",
                    "napcat.bat",
                    "launcher.bat",
                    "start.bat",
                ],
            )
        {
            self.cfg.napcat.exe = p.display().to_string();
            self.cfg.napcat.workdir = p
                .parent()
                .map(|d| d.display().to_string())
                .unwrap_or_default();
            out.push(format!("NapCat：{}", p.display()));
        }

        // 内置 SnowLuma：同样优先，且外置协议端选它时直接可用。
        if ready.snowluma.is_some()
            && (self.cfg.snowluma.exe.trim().is_empty()
                || crate::runtime::is_bundled_path(&self.cfg.snowluma.exe))
        {
            match crate::runtime::prepare_snowluma(account, astrbot_url, token) {
                Ok(spec) => {
                    let changed = self.cfg.snowluma.exe != spec.exe
                        || self.cfg.snowluma.args != spec.args
                        || self.cfg.snowluma.workdir != spec.workdir;
                    self.cfg.snowluma.exe = spec.exe;
                    self.cfg.snowluma.args = spec.args;
                    self.cfg.snowluma.workdir = spec.workdir;
                    self.cfg.snowluma.webui = spec.webui;
                    self.cfg.snowluma.env = spec.env;
                    if changed {
                        out.push(format!(
                            "SnowLuma：内置 {}",
                            crate::runtime::SNOWLUMA_VERSION
                        ));
                        for n in spec.notes {
                            self.note(n);
                        }
                    }
                }
                Err(e) => {
                    if self.cfg.snowluma.exe.trim().is_empty() {
                        out.push(format!("SnowLuma：{e}"));
                    }
                }
            }
        }
        if self.cfg.snowluma.exe.trim().is_empty()
            && let Some(p) = find_program(
                &snowluma_dirs(),
                &["snowluma.exe", "snowluma.bat", "launcher.bat", "start.bat"],
            )
        {
            self.cfg.snowluma.exe = p.display().to_string();
            self.cfg.snowluma.workdir = p
                .parent()
                .map(|d| d.display().to_string())
                .unwrap_or_default();
            out.push(format!("SnowLuma：{}", p.display()));
        }

        if self.cfg.astrbot.exe.trim().is_empty()
            && let Some((p, args, root)) = find_astrbot()
        {
            self.cfg.astrbot.exe = p.display().to_string();
            self.cfg.astrbot.args = args;
            self.cfg.astrbot.workdir = root.display().to_string();
            out.push(format!(
                "AstrBot：{}（首次 WebUI 账号 astrbot / 密码 {ASTRBOT_INITIAL_PASSWORD}）",
                p.display()
            ));
        }

        // 外置模式默认 NapCat；只检测到 SnowLuma 时自动换过去，少一个让用户选的地方。
        if self.cfg.endpoint == Endpoint::NapCat
            && self.cfg.napcat.exe.trim().is_empty()
            && !self.cfg.snowluma.exe.trim().is_empty()
        {
            self.cfg.endpoint = Endpoint::SnowLuma;
            out.push("协议端：只找到 SnowLuma，外置模式自动用它".into());
        }

        for line in &out {
            self.note(line.clone());
        }
        if out.is_empty() {
            if crate::runtime::done() {
                self.note("自动检测：没有发现新程序");
            } else {
                self.note("自动检测：内置运行时还在准备");
            }
        }
        out
    }

    pub fn configured(&self, kind: Kind) -> bool {
        !self.cfg.svc(kind).exe.trim().is_empty()
    }

    /// 端口上已有实例：标记为复用，避免 UI 显示“未启动”或重复拉起。
    pub fn mark_reused(&self, kind: Kind) {
        self.set_status(kind, Status::Reused);
    }

    /// 本机端口是否已经有服务在听：用来复用用户手动开的 AstrBot / 协议端。
    pub fn local_port_open(port: u16) -> bool {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
    }

    /// 模式切换 / 自动检测的说明；同时进「日志」页，设置页不再单独重复一块。
    pub fn note(&mut self, line: impl Into<String>) {
        let line = line.into();
        let stamp = chrono_like_now();
        self.notes.push_back(format!("{stamp} {line}"));
        crate::logs::log(format!("[{stamp}] [服务] {line}"));
        while self.notes.len() > 200 {
            self.notes.pop_front();
        }
    }

    /// 给按服务分开看的旧视图留的聚合日志；统一日志页已不再用它。
    #[allow(dead_code)]
    pub fn tail(&self, n: usize) -> Vec<String> {
        let mut out: Vec<String> = self.notes.iter().cloned().collect();
        for kind in Kind::ALL {
            let logs = self.logs(kind);
            for line in logs.iter().rev().take(3).rev() {
                out.push(format!("{} {}", kind.name(), line));
            }
        }
        if out.len() > n {
            out.split_off(out.len() - n)
        } else {
            out
        }
    }

    pub fn status(&self, kind: Kind) -> Status {
        let rt = &self.rt[kind.idx()];
        let s = rt
            .status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone());
        if matches!(s, Status::NotConfigured) && !self.cfg.svc(kind).exe.trim().is_empty() {
            Status::Stopped
        } else {
            s
        }
    }

    pub fn logs(&self, kind: Kind) -> Vec<String> {
        let rt = &self.rt[kind.idx()];
        let g = rt.log.lock().unwrap_or_else(|e| e.into_inner());
        g.iter().cloned().collect()
    }

    pub fn start(&mut self, kind: Kind) -> Result<(), String> {
        if self.status(kind).running() {
            return Err(format!("{} 已经在运行", kind.name()));
        }
        let cfg = self.cfg.svc(kind).clone();
        let exe = PathBuf::from(cfg.exe.trim());
        if cfg.exe.trim().is_empty() {
            return Err(format!("请先选择 {} 的可执行文件", kind.name()));
        }
        if !exe.is_file() {
            return Err(format!("找不到可执行文件：{}", exe.display()));
        }
        let workdir = if cfg.workdir.trim().is_empty() {
            exe.parent().unwrap_or(Path::new(".")).to_path_buf()
        } else {
            PathBuf::from(cfg.workdir.trim())
        };
        if !workdir.is_dir() {
            return Err(format!("工作目录不存在：{}", workdir.display()));
        }

        let mut cmd = command_for(&exe);
        cmd.args(split_args(&cfg.args))
            .current_dir(&workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        // AstrBot 首次初始化会随机生成 WebUI 密码；从 RustQQ 启动时固定成可预期的值。
        // 已有 data/cmd_config.json 的实例不会读取它，所以不会覆盖用户改过的密码。
        if kind == Kind::AstrBot && !cfg.env.contains_key(ASTRBOT_INITIAL_PASSWORD_ENV) {
            cmd.env(ASTRBOT_INITIAL_PASSWORD_ENV, ASTRBOT_INITIAL_PASSWORD);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        self.set_status(kind, Status::Starting);
        self.push_log(kind, format!("启动：{} {}", exe.display(), cfg.args));
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                self.set_status(kind, Status::Running(pid));
                self.push_log(kind, format!("已启动，PID {pid}"));
                let log = self.rt[kind.idx()].log.clone();
                if let Some(out) = child.stdout.take() {
                    spawn_reader(out, log.clone(), "out", kind.name());
                }
                if let Some(err) = child.stderr.take() {
                    spawn_reader(err, log.clone(), "err", kind.name());
                }
                let status = self.rt[kind.idx()].status.clone();
                let name = kind.name();
                std::thread::Builder::new()
                    .name(format!("svc-wait-{}", kind.idx()))
                    .spawn(move || {
                        let code = child.wait().ok().and_then(|s| s.code());
                        let mut g = status.lock().unwrap_or_else(|e| e.into_inner());
                        *g = Status::Exited(code);
                        drop(g);
                        let msg = format!("{name} 已退出（code {:?}）", code);
                        log_global(&name, &msg);
                        log_line(&log, msg);
                    })
                    .ok();
                Ok(())
            }
            Err(e) => {
                let msg = format!("启动失败：{e}");
                self.set_status(kind, Status::Error(msg.clone()));
                self.push_log(kind, msg.clone());
                Err(msg)
            }
        }
    }

    pub fn stop(&mut self, kind: Kind) -> Result<(), String> {
        let pid = match self.status(kind) {
            Status::Running(pid) => pid,
            Status::Reused => {
                self.set_status(kind, Status::Stopped);
                self.push_log(kind, "外部实例不托管；只解除复用，不结束进程");
                return Ok(());
            }
            Status::Starting | Status::Stopping => return Ok(()),
            _ => return Err(format!("{} 没有在运行", kind.name())),
        };
        self.set_status(kind, Status::Stopping);
        self.push_log(kind, format!("停止 PID {pid}（含子进程）"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            match cmd.spawn() {
                Ok(mut child) => {
                    let status = self.rt[kind.idx()].status.clone();
                    let log = self.rt[kind.idx()].log.clone();
                    let name = kind.name();
                    std::thread::spawn(move || {
                        let code = child.wait().ok().and_then(|s| s.code());
                        let msg = format!("{name} taskkill 返回 {:?}", code);
                        log_global(&name, &msg);
                        log_line(&log, msg);
                        if let Ok(mut g) = status.lock()
                            && matches!(*g, Status::Stopping | Status::Running(_))
                        {
                            *g = Status::Stopped;
                        }
                    });
                }
                Err(e) => {
                    self.set_status(kind, Status::Error(format!("taskkill 失败：{e}")));
                }
            }
        }
        #[cfg(not(windows))]
        {
            self.set_status(kind, Status::Stopped);
        }
        Ok(())
    }

    fn set_status(&self, kind: Kind, status: Status) {
        if let Ok(mut g) = self.rt[kind.idx()].status.lock() {
            *g = status;
        }
    }

    fn push_log(&self, kind: Kind, line: impl Into<String>) {
        let line = line.into();
        log_global(kind.name(), &line);
        log_line(&self.rt[kind.idx()].log, line);
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn push_dir(out: &mut Vec<PathBuf>, p: PathBuf) {
    if !out.iter().any(|x| x == &p) {
        out.push(p);
    }
}

/// 常见安装根目录：用户目录、桌面、LocalAppData、Program Files，再加几个盘根。
fn common_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(h) = home_dir() {
        for sub in ["Desktop", "Documents", "Downloads"] {
            push_dir(&mut out, h.join(sub));
        }
    }
    if let Some(v) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(v);
        push_dir(&mut out, p.join("Programs"));
        push_dir(&mut out, p.clone());
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(v) = std::env::var_os(key) {
            push_dir(&mut out, PathBuf::from(v));
        }
    }
    for drive in ["C:", "D:", "E:"] {
        push_dir(&mut out, PathBuf::from(format!(r"{drive}\")));
    }
    out
}

fn named_dirs(names: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for base in common_dirs() {
        if base.file_name().is_some() {
            for name in names {
                push_dir(&mut out, base.join(name));
            }
        } else {
            for name in names {
                push_dir(&mut out, base.join(name));
            }
        }
    }
    out
}

fn napcat_dirs() -> Vec<PathBuf> {
    named_dirs(&["NapCatQQ", "NapCat", "napcat"])
}

fn snowluma_dirs() -> Vec<PathBuf> {
    named_dirs(&["SnowLuma", "snowluma"])
}

fn astrbot_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(v) = std::env::var_os("ASTRBOT_ROOT") {
        push_dir(&mut out, PathBuf::from(v));
    }
    for p in named_dirs(&["AstrBot", "astrbot"]) {
        push_dir(&mut out, p);
    }
    out
}

fn find_program(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
        // 再下一层：很多包会把 exe 放在 bin/、app/ 里
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for ent in rd.flatten().take(60) {
            let sub = ent.path();
            if !sub.is_dir() {
                continue;
            }
            for name in names {
                let p = sub.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn find_astrbot() -> Option<(PathBuf, String, PathBuf)> {
    for dir in astrbot_dirs() {
        if !dir.is_dir() {
            continue;
        }
        for venv in ["venv", ".venv"] {
            let exe = dir.join(venv).join("Scripts").join("astrbot.exe");
            if exe.is_file() {
                return Some((exe, "run".into(), dir.clone()));
            }
            let py = dir.join(venv).join("Scripts").join("python.exe");
            if py.is_file() && dir.join("main.py").is_file() {
                return Some((py, "main.py".into(), dir.clone()));
            }
        }
        for name in ["astrbot.exe"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some((p, "run".into(), dir.clone()));
            }
        }
        for name in ["启动AstrBot.bat", "astrbot.bat", "start.bat"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some((p, String::new(), dir.clone()));
            }
        }
    }
    None
}

fn command_for(exe: &Path) -> Command {
    let ext = exe
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "bat" | "cmd") {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(exe);
        cmd
    } else {
        Command::new(exe)
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    stream: R,
    log: Arc<Mutex<VecDeque<String>>>,
    tag: &'static str,
    source: &'static str,
) {
    std::thread::Builder::new()
        .name(format!("svc-log-{tag}"))
        .spawn(move || {
            let reader = BufReader::new(stream);
            for line in reader.lines().map_while(Result::ok) {
                let line = line.trim_end();
                if !line.is_empty() {
                    let msg = format!("[{tag}] {line}");
                    log_global(source, &msg);
                    log_line(&log, msg);
                }
            }
        })
        .ok();
}

/// 服务输出同时进全局「日志」环，设置页/监控页不再各留一份。
fn log_global(tag: &str, line: &str) {
    crate::logs::log(format!("[{}] [{}] {}", chrono_like_now(), tag, line));
}

fn log_line(log: &Arc<Mutex<VecDeque<String>>>, line: String) {
    let Ok(mut g) = log.lock() else {
        return;
    };
    let stamp = chrono_like_now();
    g.push_back(format!("{stamp} {line}"));
    while g.len() > 300 {
        g.pop_front();
    }
}

fn chrono_like_now() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut st) };
        return format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond);
    }
    #[cfg(not(windows))]
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let secs = now % 86_400;
        format!(
            "{:02}:{:02}:{:02}",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        )
    }
}

/// 简单命令行拆分：支持单/双引号，反斜杠只在双引号内转义。
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut it = s.chars().peekable();
    while let Some(ch) = it.next() {
        // Windows 路径里的反斜杠不能当转义符吃掉；只有 \" 才还原成引号。
        if ch == '\\' && quote == Some('"') {
            if it.peek() == Some(&'"') {
                cur.push('"');
                it.next();
            } else {
                cur.push('\\');
            }
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        started |= !ch.is_whitespace();
        match ch {
            '"' | '\'' => quote = Some(ch),
            c if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => cur.push(c),
        }
    }
    if started {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_arguments_survive() {
        assert_eq!(
            split_args(r#"--name "" --other value ''"#),
            ["--name", "", "--other", "value", ""]
        );
    }

    #[test]
    fn args_keep_quotes() {
        assert_eq!(
            split_args(r#"main.py --host "127.0.0.1" --name 'a b'"#),
            vec![
                "main.py".to_string(),
                "--host".to_string(),
                "127.0.0.1".to_string(),
                "--name".to_string(),
                "a b".to_string()
            ]
        );
    }

    #[test]
    fn args_keep_windows_paths() {
        assert_eq!(
            split_args(r#""C:\Users\a\AppData\Local\RustQQ\runtime\index.js" -q 123"#),
            vec![
                r"C:\Users\a\AppData\Local\RustQQ\runtime\index.js".to_string(),
                "-q".to_string(),
                "123".to_string()
            ]
        );
    }

    #[test]
    fn mode_takeover_only_non_native() {
        assert!(!Mode::Native.takeover());
        assert!(Mode::External.takeover());
        assert!(Mode::Direct.takeover());
    }

    #[test]
    fn configs_roundtrip() {
        let mut c = Configs::default();
        c.mode = Mode::Direct;
        c.napcat.exe = r"C:\NapCat\launcher.exe".into();
        let text = serde_json::to_string(&c).unwrap();
        let back: Configs = serde_json::from_str(&text).unwrap();
        assert_eq!(back.mode, Mode::Direct);
        assert_eq!(back.napcat.exe, c.napcat.exe);
    }

    #[test]
    fn astrbot_initial_password_meets_ui_policy() {
        // AstrBot 4.x 要求至少 8 位，且同时含大写、小写和数字。
        let p = ASTRBOT_INITIAL_PASSWORD;
        assert!(p.chars().count() >= 8);
        assert!(p.chars().any(|c| c.is_ascii_uppercase()));
        assert!(p.chars().any(|c| c.is_ascii_lowercase()));
        assert!(p.chars().any(|c| c.is_ascii_digit()));
    }
}
