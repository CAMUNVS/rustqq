//! 公共小工具：字符安全截断、时间格式化、运行期路径定位、原子写盘。

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

/// 读产品环境变量：优先 `RUSTQQ_*`，回退旧的 `OPENQQ_*`。
/// 改名后旧启动脚本、计划任务和测试脚本不用立刻重写，配置也不会突然丢。
pub fn env_str(key: &str) -> Option<String> {
    std::env::var(format!("RUSTQQ_{key}"))
        .ok()
        .or_else(|| std::env::var(format!("OPENQQ_{key}")).ok())
}

/// 同 [`env_str`]，用于路径等非 UTF-8 安全的值。
pub fn env_os(key: &str) -> Option<OsString> {
    std::env::var_os(format!("RUSTQQ_{key}")).or_else(|| std::env::var_os(format!("OPENQQ_{key}")))
}

/// 按字符截断，超长补省略号。
/// 绝不能用 `String::truncate`——那是字节级截断，切在半个汉字上会直接 panic。
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

/// Unix 秒 → "HH:MM:SS"。固定 UTC+8，界面时间按北京时间显示。
pub fn fmt_time(secs: i64) -> String {
    let s = (secs + 8 * 3600).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// 用系统默认浏览器打开网址（申请 API Key 之类的跳转）。
///
/// 交给后台线程：默认浏览器冷启动、DDE 握手都可能拖住几百毫秒到几秒，
/// 不能让它占住 UI 帧。
pub fn open_url(url: &str) {
    let url = url.to_owned();
    std::thread::Builder::new()
        .name("open-url".into())
        .spawn(move || open_url_blocking(&url))
        .ok();
}

fn open_url_blocking(url: &str) {
    #[cfg(windows)]
    {
        // 第一个空参数是窗口标题占位，少了它 start 会把网址当标题
        let _ = std::process::Command::new("cmd")
            .args(["/c", "start", "", url])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// 程序所在目录：发布版取 exe 所在目录，可用 `RUSTQQ_HOME`（兼容旧 `OPENQQ_HOME`）覆盖。
/// 不要退回 `env!("CARGO_MANIFEST_DIR")`：那是编译期源码路径，烧进 exe
/// 换台机器就失效（还把开发者目录泄露出去）。
pub fn app_dir() -> PathBuf {
    if let Some(dir) = env_str("HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// QQ 空间发说说用的网页登录态：由 qzone-login.exe 扫码后写入。
pub fn qzone_cookie_path() -> PathBuf {
    app_dir().join("data").join("qzone_cookie.json")
}

/// 注入器资源定位（`qqbridge-launch.exe` / `qqbridge-hook.dll` / `hook/hook.js`）：
/// 优先 `RUSTQQ_NATIVE_DIR`（兼容旧 `OPENQQ_NATIVE_DIR`），其次 exe 旁 `native/`。
///
/// 0.4 起 native 是自有实现（见 HANDOVER-0.4.md），上游 `third_party/openqq-native`
/// 不再进构建和安装包，也就不再作为候选目录——分支上没构建 native 时这里直接
/// 返回可读的错误，界面照常启动，只提示「还没构建 native」。
pub fn native_paths() -> Result<(String, String, String), String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = env_str("NATIVE_DIR") {
        if !dir.trim().is_empty() {
            candidates.push(PathBuf::from(dir));
        }
    }
    candidates.push(app_dir().join("native"));
    // 工作副本兼容：0.4 自有 launcher 还没落地时，允许直接复用仓库里
    // third_party/openqq-native 的上游注入链（仅本机调试，不进安装包）。
    candidates.push(app_dir().join("third_party").join("openqq-native"));
    candidates.push(
        app_dir()
            .join("..")
            .join("..")
            .join("third_party")
            .join("openqq-native"),
    );
    let mut tried = Vec::new();
    for dir in &candidates {
        let launch = dir.join("bin").join("qqbridge-launch.exe");
        let bootstrap = dir.join("bin").join("qqbridge-hook.dll");
        let payload = dir.join("hook").join("hook.js");
        if launch.is_file() && bootstrap.is_file() && payload.is_file() {
            return Ok((
                launch.display().to_string(),
                bootstrap.display().to_string(),
                payload.display().to_string(),
            ));
        }
        // 兼容 0.4 之前的注入器快照（本机已安装版本仍是这套资产）：
        // 真机联调时先用它跑通，0.4 native 构建好后这段可以删。
        let legacy_launch = dir.join("bin").join("openqq-launch.exe");
        let legacy_bootstrap = dir.join("bin").join("openqq-bootstrap.dll");
        let legacy_payload = dir.join("session.cjs");
        if legacy_launch.is_file() && legacy_bootstrap.is_file() && legacy_payload.is_file() {
            return Ok((
                legacy_launch.display().to_string(),
                legacy_bootstrap.display().to_string(),
                legacy_payload.display().to_string(),
            ));
        }
        tried.push(dir.display().to_string());
    }
    Err(format!(
        "找不到注入器资源（新布局 bin/qqbridge-launch.exe、bin/qqbridge-hook.dll、hook/hook.js；\
         旧布局 bin/openqq-launch.exe、bin/openqq-bootstrap.dll、session.cjs）。\
         找过：{}。先在 native/ 里按 HANDOVER-0.4.md §3 构建，或用 RUSTQQ_NATIVE_DIR 指到有资源的目录。",
        tried.join("、")
    ))
}

/// 一次读完注册表某个键下的所有值（走 `reg.exe query`，不引第三方依赖）。
///
/// 不逐值 `reg query /v`：那要起一堆子进程，每起一个都可能闪一下控制台；
/// 这里加 `CREATE_NO_WINDOW` 彻底不建窗口，整键一次读完也把进程数压到最少。
fn reg_query_key(key: &str) -> Vec<(String, String)> {
    let mut cmd = std::process::Command::new("reg");
    cmd.args(["query", key]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut vals = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        let Some(pos) = line.find("REG_") else {
            continue;
        };
        // 值名与类型之间固定 4 空格；名字本身可能带空格，所以从 REG_ 反推
        if !line[..pos].ends_with("    ") {
            continue;
        }
        let name = line[..pos].trim();
        if name.is_empty() {
            continue;
        }
        let rest = &line[pos..];
        let mut it = rest.splitn(2, "    ");
        let kind = it.next().unwrap_or("");
        let value = it.next().unwrap_or("").trim();
        if kind.starts_with("REG_") && !value.is_empty() {
            vals.push((name.to_string(), value.to_string()));
        }
    }
    vals
}

/// 读注册表某个值（内部走整键查询）。
fn reg_query_value(key: &str, name: &str) -> Option<String> {
    reg_query_key(key)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

/// WinINET 的「不走代理」规则是否命中这个主机。
///
/// 规则形如 `*.qq.com;localhost;127.*.*.*;*china*`，分号分隔：
/// `*` 单独出现表示全绕过；`*.域名` 匹配子域和自身；`a*b` 按包含匹配；
/// 四段带 `*` 的按 IPv4 网段逐段比。
fn proxy_bypass(host: &str, rules: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    let host_parts: Vec<&str> = host.split('.').collect();
    for raw in rules.split(';') {
        let pat = raw.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if pat == "*" {
            return true;
        }
        // IPv4 网段：127.*.*.* / 172.16.*.*
        if pat.split('.').count() == 4 && host_parts.len() == 4 {
            let pp: Vec<&str> = pat.split('.').collect();
            if pp
                .iter()
                .zip(host_parts.iter())
                .all(|(a, b)| *a == "*" || a == b)
            {
                return true;
            }
            continue;
        }
        if let Some(suffix) = pat.strip_prefix("*.") {
            if host == suffix || host.ends_with(&format!(".{suffix}")) {
                return true;
            }
            continue;
        }
        if pat.len() > 2 && pat.starts_with('*') && pat.ends_with('*') {
            if host.contains(&pat[1..pat.len() - 1]) {
                return true;
            }
            continue;
        }
        if host == pat {
            return true;
        }
    }
    false
}

/// 从 `ProxyServer` 的几种写法里取出地址：
/// `127.0.0.1:7890` / `http=…;https=…` / `http://127.0.0.1:7890`。
fn pick_proxy_server(server: &str) -> Option<String> {
    let mut plain = None;
    let mut https = None;
    for part in server.split(';') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("https=") {
            https = Some(v.trim().to_string());
        } else if let Some(v) = part.strip_prefix("http=") {
            plain = Some(v.trim().to_string());
        } else if !part.is_empty() && !part.contains('=') {
            plain = Some(part.to_string());
        }
    }
    https.or(plain).filter(|s| !s.is_empty())
}

/// 系统代理（WinINET 设置）。开了才返回 `(代理地址, 绕过规则)`。
fn system_proxy() -> Option<(String, String)> {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let enable = reg_query_value(key, "ProxyEnable")?;
    let on = enable
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if u32::from_str_radix(on, 16).ok()? == 0 {
        return None;
    }
    let server = pick_proxy_server(&reg_query_value(key, "ProxyServer")?)?;
    let bypass = reg_query_value(key, "ProxyOverride").unwrap_or_default();
    Some((server, bypass))
}

/// 给目标主机挑代理地址（`http://host:port`）；该直连时返回 `None`。
///
/// `ureq` 不读系统代理：国内直连 Google 系列会一直超时，必须显式把
/// WinINET 里那份设置接过来。绕过列表（`*.cn` 等）照原样判断，免得
/// 国内接口反而被绕进代理。
pub fn proxy_for(host: &str) -> Option<String> {
    let (server, bypass) = system_proxy()?;
    if proxy_bypass(host, &bypass) {
        return None;
    }
    if host.eq_ignore_ascii_case("localhost")
        || host.starts_with("127.")
        || host.starts_with("[::1]")
    {
        return None;
    }
    Some(if server.contains("://") {
        server
    } else {
        format!("http://{server}")
    })
}

fn first_with_qq_exe(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|dir| dir.join("QQ.exe").is_file())
        .cloned()
}

/// 自动探测 QQ NT 安装目录。
///
/// 顺序：注册表（腾讯自写的安装键 + 卸载项的 DisplayIcon / InstallLocation）
/// → 环境变量指向的标准位置 → 其他盘符的常见位置。
/// 只认目录里真有 `QQ.exe` 的候选，避免把卸载残留的空目录当成安装目录。
pub fn detect_qq_root() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    // 1. 腾讯自己的安装键最准。QQ 是 32 位程序，键落在 WOW6432Node。
    for key in [
        r"HKLM\SOFTWARE\WOW6432Node\Tencent\QQNT",
        r"HKLM\SOFTWARE\Tencent\QQNT",
        r"HKCU\Software\Tencent\QQNT",
    ] {
        if let Some(v) = reg_query_value(key, "Install") {
            candidates.push(PathBuf::from(v));
        }
    }
    // 2. 卸载项：DisplayIcon 形如 `C:\...\QQ.exe,0`，InstallLocation 本身就是目录。
    for key in [
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\QQ",
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\QQ",
        r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\QQ",
    ] {
        for (name, raw) in reg_query_key(key) {
            if !(name.eq_ignore_ascii_case("DisplayIcon")
                || name.eq_ignore_ascii_case("InstallLocation"))
            {
                continue;
            }
            let cleaned = raw
                .trim()
                .trim_matches('"')
                .trim_end_matches(",0")
                .trim_matches('"')
                .trim();
            if cleaned.is_empty() {
                continue;
            }
            let p = PathBuf::from(cleaned);
            match p.extension().and_then(|e| e.to_str()) {
                Some(ext) if ext.eq_ignore_ascii_case("exe") => {
                    if let Some(parent) = p.parent() {
                        candidates.push(parent.to_path_buf());
                    }
                }
                _ => candidates.push(p),
            }
        }
    }
    // 3. 环境变量指向的标准位置。
    for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(key) {
            let base = PathBuf::from(base);
            candidates.push(base.join("Tencent").join("QQNT"));
            candidates.push(base.join("Programs").join("Tencent").join("QQNT"));
        }
    }

    // 正常安装到这一步就命中，不用扫盘
    if let Some(hit) = first_with_qq_exe(&candidates) {
        return Some(hit);
    }

    // 4. 兜底：其他盘符的常见位置（有人装到 D 盘）
    for letter in 'D'..='Z' {
        let root = format!("{letter}:\\");
        if !PathBuf::from(&root).exists() {
            continue;
        }
        for sub in [
            r"Program Files\Tencent\QQNT",
            r"Program Files (x86)\Tencent\QQNT",
            r"Tencent\QQNT",
            r"QQNT",
            r"Programs\Tencent\QQNT",
        ] {
            candidates.push(PathBuf::from(&root).join(sub));
        }
    }
    first_with_qq_exe(&candidates)
}

/// 后台串行写盘：先写 `xxx.tmp` 再 rename 原子替换。
/// 两个目的：快速连续保存的线程互踩不会写出半截 JSON；写到一半崩溃不丢旧配置。
fn writer() -> &'static Sender<WriteJob> {
    static WRITER: OnceLock<Sender<WriteJob>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            while let Ok(job) = rx.recv() {
                match job {
                    WriteJob::File(path, content) => {
                        if let Err(e) = write_file_sync(path.clone(), content) {
                            eprintln!("写入 {} 失败: {e}", path.display());
                        }
                    }
                    WriteJob::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        tx
    })
}

enum WriteJob {
    File(PathBuf, String),
    Flush(Sender<()>),
}

pub fn write_file_async(path: PathBuf, content: String) {
    let _ = writer().send(WriteJob::File(path, content));
}

pub fn flush_writes() -> bool {
    let (tx, rx) = channel();
    writer().send(WriteJob::Flush(tx)).is_ok() && rx.recv().is_ok()
}

/// 同步原子写盘。只在退出这种“写完马上要走”的场景用，别在 UI 帧里调。
pub fn write_file_sync(path: PathBuf, content: String) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &content)?;
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_不切半个汉字() {
        let s = "新增成员张三进入群聊".repeat(20);
        for n in 0..40 {
            let _ = clip(&s, n); // 不 panic 即通过
        }
    }

    #[test]
    fn clip_短串原样返回() {
        assert_eq!(clip("abc", 5), "abc");
        assert_eq!(clip("abcdef", 3), "abc…");
        assert_eq!(clip("中文测试", 2), "中文…");
    }

    #[test]
    fn fmt_time_北京时间() {
        assert_eq!(fmt_time(0), "08:00:00");
        assert_eq!(fmt_time(3661), "09:01:01");
    }

    #[test]
    fn 绕过列表认域名与网段() {
        let rules = "*.qq.com;*.cn;localhost;127.*.*.*;172.16.*.*;*.baidu.com";
        assert!(proxy_bypass("api.qq.com", rules));
        assert!(proxy_bypass("qq.com", rules));
        assert!(proxy_bypass("www.bilibili.cn", rules));
        assert!(proxy_bypass("localhost", rules));
        assert!(proxy_bypass("127.0.0.1", rules));
        assert!(proxy_bypass("172.16.3.9", rules));
        assert!(!proxy_bypass("generativelanguage.googleapis.com", rules));
        assert!(!proxy_bypass("api.openai.com", rules));
        // *.cn 不误伤 .com
        assert!(!proxy_bypass("api.agnes-ai.cn.com", rules));
    }

    #[test]
    fn 代理地址几种写法都能解析() {
        assert_eq!(
            pick_proxy_server("127.0.0.1:7890").as_deref(),
            Some("127.0.0.1:7890")
        );
        assert_eq!(
            pick_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891").as_deref(),
            Some("127.0.0.1:7891")
        );
        assert_eq!(
            pick_proxy_server("http://127.0.0.1:65532").as_deref(),
            Some("http://127.0.0.1:65532")
        );
        assert_eq!(pick_proxy_server(""), None);
    }
}
