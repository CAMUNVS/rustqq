//! QQ 桥接：启动注入器拉起 QQ，通过命名管道与 QQ 进程内的 hook 通信。
//! 协议仍是 newline-delimited JSON（hello 握手 + action/action_result/事件帧），
//! 第一版沿用上游形状，只加版本和能力握手——见 docs/qqbridge-protocol.md。
//! 事件统一转成 ws::UiEvent，界面层不需要区分数据来自 WS 还是 QQ 桥接。
//!
//! 注入器 / hook 归 `native/` 目录：0.4 起是自有实现（qqbridge-launch.exe /
//! qqbridge-hook.dll / hook/hook.js），不再随包携带上游 OpenQQ 的二进制。

use crate::message::segment::{self, Segment};
use crate::util::{clip, fmt_time};
use crate::ws::UiEvent;
use cpui::Waker;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub enum BridgeCmd {
    /// 一个 OneBot 风格动作，直接下发给 QQ 内脚本执行。
    /// `reply` 是动作回执目标：成功 / 失败都往该会话回一条消息（None 只进事件流）。
    Action {
        request: Value,
        reply: Option<(&'static str, i64, String)>,
        /// 把上游 `response` 原样交回 OneBot 服务端（要 message_id）
        data: Option<tokio::sync::oneshot::Sender<Value>>,
    },
    Shutdown,
}

/// 动作回执去向：回某个会话（插件动作），可选把原始回包交回调用方。
enum Pending {
    Reply {
        reply: Option<(&'static str, i64, String)>,
        data: Option<tokio::sync::oneshot::Sender<Value>>,
    },
}

/// 查找 QQ 安装目录里的 QQ.exe 与 wrapper.node。
pub fn inspect_qq(root: &str) -> Result<(String, String, String), String> {
    let root = std::fs::canonicalize(root).map_err(|e| format!("QQ 目录无效: {e}"))?;
    let root = root
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    let exe = format!(r"{root}\QQ.exe");
    if !std::path::Path::new(&exe).is_file() {
        return Err(format!("目录里没有 QQ.exe: {exe}"));
    }
    let config = std::fs::read_to_string(format!(r"{root}\versions\config.json"))
        .map_err(|e| format!("读取 versions/config.json 失败: {e}"))?;
    let cur = serde_json::from_str::<Value>(&config)
        .ok()
        .and_then(|v| {
            v.get("curVersion")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .ok_or("versions/config.json 缺少 curVersion")?;
    let wrapper = format!(r"{root}\versions\{cur}\resources\app\wrapper.node");
    if !std::path::Path::new(&wrapper).is_file() {
        return Err(format!("找不到 wrapper.node: {wrapper}"));
    }
    Ok((exe, wrapper, cur))
}

/// 启动桥接线程。三个路径：注入器 exe、hook dll、QQ 进程内加载的 hook.js。
pub fn start(
    qq_root: String,
    launch_exe: String,
    bootstrap_dll: String,
    payload: String,
    target_account: Option<i64>,
    auto_restart: bool,
    waker: Waker,
) -> (Receiver<UiEvent>, UnboundedSender<BridgeCmd>) {
    let (tx, rx) = channel();
    let (cmd_tx, cmd_rx) = unbounded_channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(run_hot(
            qq_root,
            launch_exe,
            bootstrap_dll,
            payload,
            target_account,
            auto_restart,
            tx,
            waker,
            cmd_rx,
        ));
    });
    (rx, cmd_tx)
}

struct Notifier {
    tx: Sender<UiEvent>,
    waker: Waker,
}

impl Notifier {
    fn send(&self, ev: UiEvent) {
        let _ = self.tx.send(ev);
        self.waker.wake();
    }
}

/// QQ 内脚本同一个 notice / request 会重复上报多帧（撤回实测 4 帧）。
/// 按帧里的 `key` 做一个小窗口去重，避免外部 bot 被同一条事件触发多次。
struct RecentKeys {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl RecentKeys {
    fn new() -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
        }
    }

    /// true = 这个 key 刚出现过，应当丢弃。
    fn duplicate(&mut self, key: &str) -> bool {
        if self.set.contains(key) {
            return true;
        }
        self.set.insert(key.to_string());
        self.order.push_back(key.to_string());
        if self.order.len() > 256 {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        false
    }
}

/// 管道名 / 握手 token 用的随机十六进制。RandomState 每个实例由系统熵播种，
/// 无法从进程号 / 时间反推——管道名与 token 是注入层唯一的信任根。
fn random_hex(bytes: usize) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut out = String::new();
    for _ in 0..bytes / 8 {
        let mut h = RandomState::new().build_hasher();
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos()
            .hash(&mut h);
        COUNTER.fetch_add(1, Ordering::Relaxed).hash(&mut h);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// QQ NT 内部接口的数字字段可能是 i64，也可能给字符串（"123456789"）。
/// 统一宽松解析，否则群号解析成 0，发送目标就变成"群 0"，消息发不出去。
fn loose_i64(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => {
            let t = s.trim().trim_matches('"');
            t.parse::<i64>()
                .ok()
                .or_else(|| t.parse::<f64>().ok().map(|f| f as i64))
        }
        _ => None,
    }
}

/// 元素数组 → (可读文本, 图片路径, @目标)。
/// `self_uin` 用于把「@ 机器人自己」标成 `[@我]`，供人格自动回复识别点名。
/// 图片取 events.cjs 解析出的本地路径 sourcePath（收图插件要用）。
fn elements_info(elements: &Value, self_uin: i64) -> (String, Vec<String>, Vec<i64>) {
    let mut out = String::new();
    let mut images = Vec::new();
    let mut ats = Vec::new();
    let Some(list) = elements.as_array() else {
        return (out, images, ats);
    };
    for el in list {
        let kind = el.get("elementType").and_then(Value::as_i64).unwrap_or(0);
        match kind {
            1 => {
                let text_el = el.get("textElement");
                let at = text_el
                    .and_then(|v| v.get("atType"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let content = text_el
                    .and_then(|v| v.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if at == 0 {
                    out.push_str(content);
                } else {
                    let at_uid = loose_i64(text_el.and_then(|v| v.get("atUid"))).unwrap_or(0);
                    if at == 1 {
                        out.push_str("[@全体]");
                    } else if self_uin != 0 && at_uid == self_uin {
                        out.push_str("[@我]");
                        ats.push(at_uid);
                    } else {
                        if at_uid != 0 {
                            ats.push(at_uid);
                        }
                        out.push_str(content.trim());
                        if content.trim().is_empty() {
                            out.push_str("[@]");
                        }
                    }
                }
            }
            2 => {
                out.push_str("[图片]");
                // events.cjs 会把下载好的本地路径挂到元素顶层 sourcePath
                let path = el
                    .get("sourcePath")
                    .or_else(|| el.get("picElement").and_then(|v| v.get("sourcePath")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                if let Some(p) = path {
                    images.push(p.to_string());
                }
            }
            3 => out.push_str("[文件]"),
            4 => out.push_str("[语音]"),
            5 => out.push_str("[视频]"),
            // 小黄脸(6) / 表情包(11)：QQ 只给表情编号，给不了图。
            // faceText 里通常带表情名（[微笑]），表情包把图落到本地后 events.cjs 会挂 sourcePath，
            // 两者都尽量往上带，模型才分得清"发了个啥表情"。
            6 | 11 => {
                let name = el
                    .get("faceElement")
                    .and_then(|f| f.get("faceText"))
                    .or_else(|| {
                        el.get("marketFaceElement")
                            .and_then(|f| f.get("faceName"))
                    })
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                match name {
                    Some(n) => {
                        out.push_str(n);
                        if !n.starts_with('[') {
                            out.push_str("[表情]");
                        }
                    }
                    None => out.push_str("[表情]"),
                }
                let path = el
                    .get("sourcePath")
                    .or_else(|| {
                        el.get("marketFaceElement")
                            .and_then(|v| v.get("sourcePath"))
                    })
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                if let Some(p) = path {
                    images.push(p.to_string());
                }
            }
            7 => {
                out.push_str("[引用]");
                // events.cjs 会把被引用那条消息的文本 / 图片翻出来挂在 replyElement.openqq：
                // 只给一个 [引用] 的话，问"图里是什么"时模型连图的存在都不知道。
                if let Some(q) = el.get("replyElement").and_then(|r| r.get("openqq")) {
                    if let Some(t) = q
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                    {
                        out.push_str("「");
                        out.push_str(&clip(t, 120));
                        out.push_str("」");
                    }
                    if let Some(arr) = q.get("images").and_then(Value::as_array) {
                        for p in arr
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            images.push(p.to_string());
                        }
                    }
                }
            }
            10 => out.push_str("[卡片]"),
            16 => {
                out.push_str("[转发]");
                // events.cjs 把合并转发的原生引用挂在 multiForwardMsgElement.openqq：
                // get_forward_msg 要靠它（chatType / peerUid / root / parent）回查。
                if let Some(r) = el
                    .get("multiForwardMsgElement")
                    .and_then(|f| f.get("openqq"))
                    .and_then(|o| o.get("parent"))
                {
                    out.push(' ');
                    out.push_str(&r.to_string().trim_matches('"'));
                }
            }
            _ => out.push_str("[消息]"),
        }
    }
    (out, images, ats)
}

/// 元素数组 → OneBot v11 消息段数组。
///
/// 只做结构转换，不改语义：图片用 QQ 落盘的 `sourcePath`，
/// @ 用 `atUid`，引用用 `replyElement.openqq.msgId`。
/// 外部 bot 拿到的是能直接读的段，而不是 `[图片]` / `[@我]` 这种占位文本。
fn elements_to_segments(elements: &Value, self_uin: i64) -> Option<Value> {
    let list = elements.as_array()?;
    let mut segs: Vec<Segment> = Vec::new();
    for el in list {
        let kind = el.get("elementType").and_then(Value::as_i64).unwrap_or(0);
        match kind {
            1 => {
                let text_el = el.get("textElement");
                let at = text_el
                    .and_then(|v| v.get("atType"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let content = text_el
                    .and_then(|v| v.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if at == 0 {
                    if !content.is_empty() {
                        segs.push(Segment::text(content));
                    }
                } else if at == 1 {
                    segs.push(Segment::at("all"));
                } else {
                    let at_uid = loose_i64(text_el.and_then(|v| v.get("atUid"))).unwrap_or(0);
                    if at_uid != 0 {
                        // 自己也算普通 at：OneBot 侧不区分「@我」，由 bot 自己判断。
                        let _ = self_uin;
                        segs.push(Segment::at(at_uid.to_string()));
                    } else if !content.is_empty() {
                        segs.push(Segment::text(content));
                    }
                }
            }
            2 => {
                let path = el
                    .get("sourcePath")
                    .or_else(|| el.get("picElement").and_then(|v| v.get("sourcePath")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                match path {
                    Some(p) => segs.push(Segment::image(p)),
                    None => segs.push(Segment::text("[图片]")),
                }
            }
            3 => {
                let file = el
                    .get("fileElement")
                    .and_then(|f| {
                        f.get("filePath")
                            .or_else(|| f.get("fileName"))
                            .or_else(|| f.get("fileUuid"))
                    })
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                match file {
                    Some(f) => segs.push(Segment::new("file").with("file", f)),
                    None => segs.push(Segment::text("[文件]")),
                }
            }
            4 => {
                let file = el
                    .get("pttElement")
                    .and_then(|p| p.get("filePath").or_else(|| p.get("fileName")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                match file {
                    Some(f) => segs.push(Segment::new("record").with("file", f)),
                    None => segs.push(Segment::text("[语音]")),
                }
            }
            5 => {
                let file = el
                    .get("videoElement")
                    .and_then(|v| v.get("filePath").or_else(|| v.get("fileName")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                match file {
                    Some(f) => segs.push(Segment::new("video").with("file", f)),
                    None => segs.push(Segment::text("[视频]")),
                }
            }
            6 | 11 => {
                let id = el
                    .get("faceElement")
                    .and_then(|f| f.get("faceIndex"))
                    .and_then(Value::as_i64)
                    .or_else(|| {
                        el.get("marketFaceElement")
                            .and_then(|f| f.get("emojiId"))
                            .and_then(Value::as_i64)
                    });
                match id {
                    Some(id) => segs.push(Segment::new("face").with("id", id.to_string())),
                    None => segs.push(Segment::text("[表情]")),
                }
            }
            7 => {
                let q = el.get("replyElement");
                let msg_id = q
                    .and_then(|r| r.get("openqq"))
                    .and_then(|o| o.get("msgId"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        q.and_then(|r| r.get("replayMsgId"))
                            .map(|v| v.to_string().trim_matches('"').to_string())
                            .filter(|s| s != "0" && !s.is_empty())
                    });
                match msg_id {
                    Some(id) => segs.push(Segment::new("reply").with("id", id)),
                    None => segs.push(Segment::text("[引用]")),
                }
            }
            10 => segs.push(Segment::text("[卡片]")),
            16 => {
                let reference = el
                    .get("multiForwardMsgElement")
                    .and_then(|f| f.get("openqq"));
                match reference {
                    Some(r) => {
                        let id = r
                            .get("parent")
                            .map(|v| v.to_string().trim_matches('"').to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "0".into());
                        segs.push(
                            Segment::new("forward")
                                .with("id", id)
                                .with("openqq_ref", r.clone()),
                        );
                    }
                    None => segs.push(Segment::text("[转发]")),
                }
            }
            _ => segs.push(Segment::text("[消息]")),
        }
    }
    Some(segment::to_array(&segs))
}

/// 合并转发卡片：`elementType: 10` 且 app 是 `com.tencent.multimsg` 时，
/// 原样返回 `arkElement.bytesData`。这段 JSON 就是卡片本身——标题、摘要行、
/// `查看 N 条转发消息`、resid 全在里面，发回去即复现同一张卡。
/// 客户端自己发的卡片同样带空 resid，所以透传不依赖本地上传。
fn card_of(elements: &Value) -> String {
    let Some(list) = elements.as_array() else {
        return String::new();
    };
    for el in list {
        if el.get("elementType").and_then(Value::as_i64) != Some(10) {
            continue;
        }
        let Some(bytes) = el
            .get("arkElement")
            .and_then(|a| a.get("bytesData"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        // 只认聊天记录卡：其它 ARK（小程序 / 音乐 / 广告）透传没有意义
        if bytes.contains("com.tencent.multimsg") && bytes.len() <= 65536 {
            return bytes.to_string();
        }
    }
    String::new()
}

/// QQ 内脚本事件帧 → 界面事件。
fn convert(frame: &Value) -> Option<UiEvent> {
    let kind = frame.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        // 登录就绪：把 self_id 交给宿主，OneBot 服务端拿它当 self_id / 账号
        "session_ready" => Some(UiEvent::Account {
            user_id: loose_i64(frame.get("self_id")).unwrap_or(0),
            nickname: frame
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        }),
        "message" => {
            let msg = frame.get("message")?;
            let chat_type = loose_i64(msg.get("chatType")).unwrap_or(1);
            let group = chat_type == 2;
            let id = if group {
                loose_i64(msg.get("peerUin")).or_else(|| loose_i64(msg.get("peerUid")))
            } else {
                loose_i64(msg.get("senderUin")).or_else(|| loose_i64(msg.get("senderUid")))
            }
            .unwrap_or(0);
            // 昵称优先：群名片 > 昵称 > QQ 号。纯数字不配当"名字"学走，
            // 否则私聊会话会显示成「1234567 (1234567)」。
            let from = msg
                .get("sendMemberName")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    msg.get("sendNickName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                })
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    msg.get("senderUin")
                        .map(|v| v.to_string().trim_matches('"').to_string())
                        .unwrap_or_else(|| "未知".into())
                });
            // 自己的 QQ 号：事件帧顶层是 self:{uin,uid}，消息体里也可能带 selfUin。
            let self_id = loose_i64(msg.get("selfUin"))
                .or_else(|| loose_i64(frame.get("selfUin")))
                .or_else(|| frame.get("self").and_then(|s| loose_i64(s.get("uin"))))
                .unwrap_or(0);
            // 戳一戳在 QQ 里是一条灰条消息；OneBot 客户端等的是 notice.notify.poke。
            if let Some(poke) = msg.get("poke") {
                let operator = loose_i64(poke.get("userUin")).unwrap_or(0);
                let target = loose_i64(poke.get("targetUin")).unwrap_or(0);
                let mut ev = json!({
                    "post_type": "notice",
                    "notice_type": "notify",
                    "sub_type": "poke",
                    "self_id": self_id,
                    "user_id": operator,
                    "target_id": target,
                    "time": loose_i64(msg.get("msgTime"))
                        .or_else(|| loose_i64(frame.get("time")))
                        .unwrap_or_else(|| crate::onebot::unix_now() as i64),
                });
                if group {
                    ev["group_id"] = json!(id);
                }
                return Some(UiEvent::Raw(ev));
            }
            let (text, images, ats) = match msg.get("elements") {
                Some(els) => elements_info(els, self_id),
                None => ("[无法解析的消息]".into(), Vec::new(), Vec::new()),
            };
            let raw = msg
                .get("elements")
                .and_then(|els| elements_to_segments(els, self_id))
                .unwrap_or(Value::Null);
            let card = msg.get("elements").map(card_of).unwrap_or_default();
            let text = if text.is_empty() {
                "[无法解析的消息]".into()
            } else {
                text
            };
            let time = loose_i64(msg.get("msgTime"))
                .map(fmt_time)
                .unwrap_or_else(|| "--:--:--".into());
            let msg_id = msg
                .get("msgId")
                .map(|v| v.to_string().trim_matches('"').to_string())
                .unwrap_or_default();
            Some(UiEvent::Message {
                time,
                from,
                text,
                mtype: if group { "group" } else { "private" }.into(),
                id,
                uid: loose_i64(msg.get("senderUin"))
                    .or_else(|| loose_i64(msg.get("senderUid")))
                    .unwrap_or(0),
                self_id,
                msg_id,
                ats,
                images,
                card,
                // QQ 元素已转成 OneBot 段：图片 / @ / 引用都不再退化成占位文本
                raw,
            })
        }
        "hello" => None,
        // QQ 内脚本已经产出 OneBot 形状的 notice / request：把 event 摊平、
        // 补 post_type / self_id / time 后直接进服务端总线，Rust 侧不再按 kind 猜字段。
        "notice" | "request" => {
            let mut ev = frame.get("event").cloned().unwrap_or(Value::Null);
            if let Some(obj) = ev.as_object_mut() {
                if obj.get("self_id").and_then(Value::as_i64).unwrap_or(0) == 0 {
                    if let Some(uid) = frame.get("self").and_then(|s| loose_i64(s.get("uin"))) {
                        obj.insert("self_id".into(), json!(uid));
                    }
                }
                if obj.get("time").and_then(Value::as_i64).unwrap_or(0) == 0 {
                    if let Some(t) = loose_i64(frame.get("time")).filter(|t| *t > 0) {
                        obj.insert("time".into(), json!(t));
                    }
                }
                if let Some(key) = frame
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty())
                {
                    obj.insert("openqq_key".into(), json!(key));
                }
                obj.insert("post_type".into(), json!(kind));
                // 原生帧里的群号 / QQ 号有时是字符串；OneBot 客户端普遍按整数解析。
                for key in [
                    "self_id",
                    "time",
                    "group_id",
                    "user_id",
                    "operator_id",
                    "target_id",
                    "message_id",
                    "duration",
                ] {
                    if obj.get(key).and_then(Value::as_str).is_some() {
                        if let Some(n) = loose_i64(obj.get(key)) {
                            obj.insert(key.into(), json!(n));
                        }
                    }
                }
            }
            Some(UiEvent::Raw(ev))
        }
        _ => {
            let time = loose_i64(frame.get("time"))
                .map(fmt_time)
                .unwrap_or_else(|| "--:--:--".into());
            // 按字符截断：字节级 truncate 切在半个汉字上会 panic，桥接线程直接死
            let detail = clip(&frame.to_string(), 220);
            Some(UiEvent::Event {
                time,
                kind: kind.to_string(),
                detail,
                target: loose_i64(frame.get("group_id"))
                    .map(|g| ("group", g))
                    .or_else(|| loose_i64(frame.get("user_id")).map(|u| ("private", u)))
                    .or_else(|| loose_i64(frame.get("peerUin")).map(|u| ("private", u))),
            })
        }
    }
}

/// 桥接线程直接推 OneBot：不等 UI 帧。
///
/// QQ 窗口最小化时 UI 线程不跑帧，之前事件全积压在 `drain()` 里，外部 bot
/// 会静默断流。这里在拿到帧的当下就进服务端总线；UI 稍后补推同一条事件
/// 会被 `State::publish` 按 message_id / key 幂等丢掉。
fn publish_direct(ev: &UiEvent) {
    let Some(ob) = crate::onebot::state() else {
        return;
    };
    match ev {
        UiEvent::Account { user_id, nickname } => {
            if *user_id > 0 {
                ob.set_account(*user_id, nickname.clone());
                ob.set_online(true);
                if nickname.trim().is_empty() {
                    crate::onebot::probe_nickname();
                }
            }
        }
        UiEvent::Raw(raw) => {
            let mut event = raw.clone();
            if let Some(obj) = event.as_object_mut() {
                if obj.get("self_id").and_then(Value::as_i64).unwrap_or(0) == 0 {
                    let self_id = ob.account_id();
                    if self_id > 0 {
                        obj.insert("self_id".into(), json!(self_id));
                    }
                }
                if obj.get("time").and_then(Value::as_i64).unwrap_or(0) == 0 {
                    obj.insert("time".into(), json!(crate::onebot::unix_now()));
                }
            }
            ob.publish(event);
        }
        UiEvent::Message {
            from,
            text,
            mtype,
            id,
            uid,
            self_id,
            msg_id,
            raw,
            ..
        } => {
            let message_type = if mtype == "group" { "group" } else { "private" };
            let sub_type = if message_type == "group" {
                "normal"
            } else {
                "friend"
            };
            let mid = ob.intern_msg_id(msg_id);
            if mid > 0 {
                ob.remember_ref(mid, message_type, *id);
            }
            // 合并转发段带原生引用；OneBot 的 get_forward_msg 只拿 id，
            // 这里把 id → 原生引用存起来，出站时再还原。
            if let Some(segs) = raw.as_array() {
                for seg in segs {
                    if seg.get("type").and_then(Value::as_str) != Some("forward") {
                        continue;
                    }
                    let Some(data) = seg.get("data") else {
                        continue;
                    };
                    let id = data
                        .get("id")
                        .map(|v| v.to_string().trim_matches('"').to_string());
                    let r = data.get("openqq_ref");
                    if let (Some(id), Some(r)) = (id.filter(|s| !s.is_empty()), r) {
                        ob.remember_forward(&id, r.clone());
                    }
                }
            }
            if ob.account_id() == 0 && *self_id > 0 {
                ob.set_account(*self_id, String::new());
            }
            ob.set_online(true);
            let ev = crate::onebot::event::message(&crate::onebot::event::Message {
                time: crate::onebot::unix_now(),
                self_id: *self_id,
                message_type,
                sub_type,
                target_id: *id,
                user_id: *uid,
                nickname: from,
                message_id: mid,
                self_sent: *self_id != 0 && *uid == *self_id,
                raw,
                fallback_text: text,
            });
            ob.publish(ev);
        }
        UiEvent::Status(msg) if msg.contains("断开") => ob.set_online(false),
        _ => {}
    }
}

#[allow(dead_code)] // 保留旧的一次性注入路径，便于对照回退
async fn run(
    qq_root: String,
    launch_exe: String,
    bootstrap_dll: String,
    payload: String,
    tx: Sender<UiEvent>,
    waker: Waker,
    mut cmd_rx: UnboundedReceiver<BridgeCmd>,
) {
    #[cfg(not(windows))]
    {
        let _ = (qq_root, launch_exe, bootstrap_dll, payload, cmd_rx);
        Notifier { tx, waker }.send(UiEvent::Status("QQ 桥接目前仅支持 Windows".into()));
        return;
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let note = Notifier { tx, waker };

        let (exe, wrapper, version) = match inspect_qq(&qq_root) {
            Ok(v) => v,
            Err(e) => {
                note.send(UiEvent::Status(format!("QQ 环境检查失败: {e}")));
                return;
            }
        };
        note.send(UiEvent::Status(format!("QQ {version} 检查通过，正在启动…")));

        // 原始帧录制：真机上的 notice / request 形状只能从录下来的帧里确认
        crate::bridge_record::start();
        if let Some(p) = crate::bridge_record::path() {
            note.send(UiEvent::Event {
                time: "--:--:--".into(),
                kind: "record".into(),
                detail: format!("桥接帧录制：{p}"),
                target: None,
            });
        }

        let pipe = format!(r"\\.\pipe\rustqq-{}", random_hex(16));
        let token = random_hex(32);
        let config = json!({ "pipe": pipe, "token": token });
        // 与上游 bootstrapInput 相同的注入入口脚本
        let source = format!(
            "(() => {{ const load = typeof require === 'function' ? require : process.getBuiltinModule?.('module')?.createRequire(process.execPath) ?? process.mainModule?.require.bind(process.mainModule); if (!load) throw new Error('QQ 没有可用 CommonJS 入口'); try {{ return load({}).startNative({}, globalThis.__openqq_exports); }} finally {{ delete globalThis.__openqq_exports; }} }})()",
            serde_json::to_string(&payload).unwrap(),
            serde_json::to_string(&config).unwrap(),
        );

        let server = match ServerOptions::new().first_pipe_instance(true).create(&pipe) {
            Ok(s) => s,
            Err(e) => {
                note.send(UiEvent::Status(format!("创建命名管道失败: {e}")));
                return;
            }
        };

        // 启动注入器。stdin 必须保持打开：关闭会触发它的取消逻辑。
        // CREATE_NO_WINDOW：注入器是控制台程序，不给它弹黑框。
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = match std::process::Command::new(&launch_exe)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                note.send(UiEvent::Status(format!("启动注入器失败: {e}")));
                return;
            }
        };
        let mut stdin = child.stdin.take().expect("stdin");
        let input = format!("{exe}\n{wrapper}\n{bootstrap_dll}\n{source}\n");
        if std::io::Write::write_all(&mut stdin, input.as_bytes()).is_err() {
            note.send(UiEvent::Status("写入注入器配置失败".into()));
            reap(child);
            return;
        }
        let stderr = child.stderr.take().expect("stderr");
        note.send(UiEvent::Status("注入器已启动，等待 QQ 挂接…".into()));

        // 注入器 stderr → 事件流
        let (log_tx, mut log_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                if log_tx.send(line).is_err() {
                    break;
                }
            }
        });

        // 等待 QQ 内脚本连入（30 秒，与注入器一致）
        let connected = tokio::time::timeout(Duration::from_secs(30), server.connect()).await;
        let client = match connected {
            Ok(Ok(())) => server,
            Ok(Err(e)) => {
                note.send(UiEvent::Status(format!("管道等待失败: {e}")));
                let _ = std::io::Write::write_all(&mut stdin, b"x");
                reap(child);
                return;
            }
            Err(_) => {
                note.send(UiEvent::Status("等待 QQ 挂接超时（30 秒）".into()));
                let _ = std::io::Write::write_all(&mut stdin, b"x");
                reap(child);
                return;
            }
        };
        // 为重连准备下一个管道实例
        let next = ServerOptions::new().create(&pipe).ok();

        let mut lines = BufReader::new(client).lines();

        // hello 握手
        let authed = loop {
            match tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await {
                Ok(Ok(Some(line))) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        crate::bridge_record::record("in", &v);
                    } else {
                        crate::bridge_record::line("in", &line);
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if v.get("type").and_then(Value::as_str) == Some("hello")
                        && v.get("token").and_then(Value::as_str) == Some(token.as_str())
                    {
                        note.send(UiEvent::Status(format!(
                            "QQ 已挂接（pid {}）",
                            v.get("pid").and_then(Value::as_i64).unwrap_or(0)
                        )));
                        break true;
                    }
                    note.send(UiEvent::Status("握手失败：token 不匹配".into()));
                    break false;
                }
                _ => {
                    note.send(UiEvent::Status("QQ 内脚本未完成握手".into()));
                    break false;
                }
            }
        };
        if !authed {
            let _ = std::io::Write::write_all(&mut stdin, b"x");
            reap(child);
            return;
        }

        // 主循环
        // 退回执的动作：action id → 回执去向（会话 / 重试队列）
        let mut pending: HashMap<String, Pending> = HashMap::new();
        let mut recent = RecentKeys::new();
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    match line {
                        Ok(Some(line)) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                                crate::bridge_record::record("in", &v);
                            } else {
                                crate::bridge_record::line("in", &line);
                            }
                            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue; };
                            // 同一 notice / request 重复上报时只放第一帧进事件流
                            if matches!(v.get("type").and_then(Value::as_str), Some("notice" | "request")) {
                                if let Some(key) = v.get("key").and_then(Value::as_str) {
                                    if recent.duplicate(key) {
                                        continue;
                                    }
                                }
                            }
                            if v.get("type").and_then(Value::as_str) == Some("action_result") {
                                // 带回执的动作把结果送回发起会话；其余动作失败必须显形，
                                // 否则"发不出去"是无声的。
                                let resp = v.get("response");
                                let ok = resp.and_then(|r| r.get("status")).and_then(Value::as_str) == Some("ok");
                                let msg = resp
                                    .and_then(|r| r.get("message"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("未知原因")
                                    .to_string();
                                let id = v.get("id").and_then(Value::as_str).unwrap_or("");
                                match pending.remove(id) {
                                    Some(Pending::Reply { reply, data }) => {
                                        // 原始回包先交给 OneBot 服务端（要 data.message_id），
                                        // UI 回执再照旧走事件流
                                        if let Some(tx) = data {
                                            let _ = tx.send(resp.cloned().unwrap_or(Value::Null));
                                        }
                                        if let Some((mtype, sid, label)) = reply {
                                            note.send(UiEvent::ActionReply { mtype, id: sid, label, ok, message: msg });
                                        }
                                    }
                                    None if !ok => {
                                        // 没有回执对象的动作（比如签到 / 撤回）失败时也要在事件流留全量原因，
                                        // 状态栏只有一行，长错误会被截掉
                                        note.send(UiEvent::Event {
                                            time: "--:--:--".into(),
                                            kind: "send.error".into(),
                                            detail: msg.clone(),
                                            target: None,
                                        });
                                        note.send(UiEvent::Status(format!("QQ 发送失败: {msg}")));
                                    }
                                    None => {}
                                }
                            } else if let Some(ev) = convert(&v) {
                                publish_direct(&ev);
                                note.send(ev);
                            }
                        }
                        Ok(None) => {
                            note.send(UiEvent::Status("QQ 连接已断开".into()));
                            break;
                        }
                        Err(e) => {
                            note.send(UiEvent::Status(format!("管道读取失败: {e}")));
                            break;
                        }
                    }
                }
                log = log_rx.recv() => {
                    if let Some(line) = log {
                        crate::bridge_record::line("native", &line);
                        // QQ NT 自身的 [XXX][INFO] 内部日志会刷屏（音频渲染等），只放行非日志行。
                        let is_qq_log = line.contains("[INFO]")
                            || line.contains("[WARN]")
                            || line.contains("[ERROR]")
                            || line.contains("[DEBUG]");
                        if !is_qq_log {
                            note.send(UiEvent::Event {
                                time: "--:--:--".into(),
                                kind: "native".into(),
                                detail: line,
                                target: None,
                            });
                        }
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(BridgeCmd::Action { request, reply, data }) => {
                            let id = random_hex(16);
                            // 只留最近一批，防止上游不回包时越攒越多
                            if pending.len() > 128 {
                                pending.clear();
                            }
                            if reply.is_some() || data.is_some() {
                                pending.insert(id.clone(), Pending::Reply { reply, data });
                            }
                            let frame_value = json!({ "type": "action", "id": id, "request": request });
                            crate::bridge_record::record("out", &frame_value);
                            let frame = frame_value.to_string() + "\n";
                            if let Err(e) = lines.get_mut().write_all(frame.as_bytes()).await {
                                pending.remove(&id);
                                note.send(UiEvent::Status(format!("动作发送失败: {e}")));
                                break;
                            }
                        }
                        Some(BridgeCmd::Shutdown) | None => {
                            note.send(UiEvent::Status("桥接已停止".into()));
                            break;
                        }
                    }
                }
            }
        }

        // 收尾：取消注入器（写一个字节触发其取消逻辑），并收尸子进程，
        // 反复挂接不再堆积僵尸进程。
        let _ = std::io::Write::write_all(&mut stdin, b"x");
        let _ = next; // 保持管道实例存活到此
        reap(child);
    }
}

/// 读取 agent.json 并确认里面的 QQ 进程还活着。
/// 只看文件存在会把“QQ 已关、文件残留”误判成常驻 hook，于是一直等而不注入。
#[cfg(windows)]
fn live_agent_pid(path: &std::path::Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let pid = v.get("pid")?.as_u64()? as u32;
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let line = s.lines().find(|l| !l.trim().is_empty())?;
    // CSV 第一列是映像名。PID 被 RuntimeBroker 等系统进程复用时，只匹配
    // PID 会把它们误认成常驻 hook；至少要求进程名仍是 QQ.exe。
    let image = line.split(',').next()?.trim().trim_matches('"');
    image.eq_ignore_ascii_case("QQ.exe").then_some(pid)
}

/// 热附着主循环：固定管道 + 常驻 hook。
///
/// 首次没有 agent.json 时走一次上游 launcher（可选先重启 QQ）；
/// 之后 RustQQ 重启只重建同一个命名管道，hook 自己每秒重连，不再碰 QQ 进程。
#[cfg(windows)]
async fn run_hot(
    qq_root: String,
    launch_exe: String,
    bootstrap_dll: String,
    payload: String,
    target_account: Option<i64>,
    auto_restart: bool,
    tx: Sender<UiEvent>,
    waker: Waker,
    mut cmd_rx: UnboundedReceiver<BridgeCmd>,
) {
    use tokio::net::windows::named_pipe::ServerOptions;
    let note = Notifier { tx, waker };

    let (exe, wrapper, version) = match inspect_qq(&qq_root) {
        Ok(v) => v,
        Err(e) => {
            note.send(UiEvent::Status(format!("QQ 环境检查失败: {e}")));
            return;
        }
    };

    // 固定管道 / token / agent 文件都放程序目录；同一台机器同一账号始终用同一组。
    let key = format!("{}|{:?}", crate::util::app_dir().display(), target_account);
    let mut hash = 0xcbf29ce484222325u64;
    for b in key.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let pipe = format!(r"\\.\pipe\openqq-rs-{hash:016x}");
    let token_path = crate::util::app_dir().join("bridge-token.txt");
    let token = std::fs::read_to_string(&token_path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 16)
        .unwrap_or_else(|| {
            let t = random_hex(32);
            let _ = std::fs::write(&token_path, &t);
            t
        });
    let agent_file = crate::util::app_dir().join("agent.json");
    let config = json!({
        "pipe": pipe,
        "token": token,
        "target_uin": target_account,
        "agent_file": agent_file.display().to_string(),
        "trace_file": if crate::util::env_os("DEBUG_HOOK").is_some() {
            crate::util::app_dir().join("hook-trace.log").display().to_string()
        } else {
            String::new()
        },
    });
    let source = format!(
        "(() => {{ const load = typeof require === 'function' ? require : process.getBuiltinModule?.('module')?.createRequire(process.execPath) ?? process.mainModule?.require.bind(process.mainModule); if (!load) throw new Error('QQ 没有可用 CommonJS 入口'); try {{ return load({}).startNative({}, globalThis.__openqq_exports); }} finally {{ delete globalThis.__openqq_exports; }} }})()",
        serde_json::to_string(&payload).unwrap(),
        serde_json::to_string(&config).unwrap(),
    );
    let _ = std::fs::write(
        crate::util::app_dir().join("bridge.json"),
        serde_json::to_string_pretty(&config).unwrap_or_default(),
    );

    let mut child: Option<std::process::Child> = None;
    let mut stdin: Option<std::process::ChildStdin> = None;
    let mut log_rx: Option<UnboundedReceiver<String>> = None;

    let spawn_launcher = |note: &Notifier,
                          child: &mut Option<std::process::Child>,
                          stdin: &mut Option<std::process::ChildStdin>,
                          log_rx: &mut Option<UnboundedReceiver<String>>|
     -> bool {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        match std::process::Command::new(&launch_exe)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(mut c) => {
                let mut si = c.stdin.take().expect("stdin");
                let input = format!("{exe}\n{wrapper}\n{bootstrap_dll}\n{source}\n");
                if std::io::Write::write_all(&mut si, input.as_bytes()).is_err() {
                    note.send(UiEvent::Status("写入注入器配置失败".into()));
                    reap(c);
                    return false;
                }
                let stderr = c.stderr.take().expect("stderr");
                let (log_tx, lrx) = tokio::sync::mpsc::unbounded_channel::<String>();
                std::thread::spawn(move || {
                    use std::io::BufRead;
                    for line in std::io::BufReader::new(stderr)
                        .lines()
                        .map_while(Result::ok)
                    {
                        if log_tx.send(line).is_err() {
                            break;
                        }
                    }
                });
                *child = Some(c);
                *stdin = Some(si);
                *log_rx = Some(lrx);
                true
            }
            Err(e) => {
                note.send(UiEvent::Status(format!("启动注入器失败: {e}")));
                false
            }
        }
    };

    let agent_pid = live_agent_pid(&agent_file);
    let mut launched = false;
    let mut first_pipe = true;

    if agent_pid.is_none() {
        let _ = std::fs::remove_file(&agent_file);
        if auto_restart {
            note.send(UiEvent::Status(
                "热附着首次安装：正在重启 QQ 以注入常驻 hook…".into(),
            ));
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/IM", "QQ.exe"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        note.send(UiEvent::Status(format!(
            "QQ {version} 检查通过，正在注入常驻 hook…"
        )));
        if !spawn_launcher(&note, &mut child, &mut stdin, &mut log_rx) {
            return;
        }
        launched = true;
        if !auto_restart {
            // 运行中的 QQ 首次注入不一定能拿到 session hook；不强制杀 QQ，
            // 但把下一步说清楚，避免用户对着“等待会话就绪”干等。
            note.send(UiEvent::Status(
                "已注入运行中的 QQ；若迟迟没有「QQ 会话就绪」，请重启 QQ 或勾选「启动时自动接管 QQ」"
                    .into(),
            ));
        }
    } else {
        note.send(UiEvent::Status(format!(
            "检测到常驻 hook（pid {}），等待 RustQQ 重连…",
            agent_pid.unwrap_or(0)
        )));
    }

    'conn: loop {
        // 新连接用同一个管道名。旧 server 已随上一轮 lines 释放；
        // 若内核还占着名字，短暂重试，不能把整个桥接判死。
        let mut server = None;
        for _ in 0..20 {
            match ServerOptions::new()
                .first_pipe_instance(first_pipe)
                .create(&pipe)
            {
                Ok(s) => {
                    server = Some(s);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        let server = match server {
            Some(s) => s,
            None => {
                note.send(UiEvent::Status(
                    "创建命名管道失败（可能另一个 RustQQ 实例在运行）".into(),
                ));
                break;
            }
        };
        first_pipe = false;

        let wait = if launched { 45 } else { 600 };
        let client = {
            // 等待 hook 连接时也要能响应「停止桥接」；否则旧 run_hot
            // 会占着命名管道等到 600 秒超时，新的挂接必然抢不到实例。
            let connect = tokio::time::timeout(Duration::from_secs(wait), server.connect());
            tokio::pin!(connect);
            loop {
                tokio::select! {
                    res = &mut connect => break res,
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(BridgeCmd::Shutdown) | None => {
                                note.send(UiEvent::Status("桥接已停止".into()));
                                break 'conn;
                            }
                            Some(BridgeCmd::Action { data, .. }) => {
                                // 还没连上 QQ，动作无法执行；给等待方一个明确失败。
                                let resp = json!({
                                    "status": "failed",
                                    "retcode": 1403,
                                    "message": "QQ 桥接尚未连接",
                                });
                                if let Some(tx) = data {
                                    let _ = tx.send(resp);
                                }
                            }
                        }
                    }
                }
            }
        };
        let client = match client {
            Ok(Ok(())) => server,
            Ok(Err(e)) => {
                note.send(UiEvent::Status(format!("管道等待失败: {e}")));
                break;
            }
            Err(_) if launched => {
                // 注入器只起一次。QQ 可能停在登录窗口，不能反复 taskkill；
                // 保持管道监听，用户登录后 session hook 会自己连上来。
                if auto_restart {
                    note.send(UiEvent::Status(
                        "QQ 已启动，等待登录固定账号（登录后自动接管）…".into(),
                    ));
                } else {
                    note.send(UiEvent::Status(
                        "等待 QQ 会话 hook 接入；若一直没有「QQ 会话就绪」，请重启 QQ 或勾选「启动时自动接管 QQ」"
                            .into(),
                    ));
                }
                launched = false;
                continue;
            }
            Err(_) => {
                note.send(UiEvent::Status("等待 QQ 登录 / 常驻 hook 重连…".into()));
                continue;
            }
        };

        let mut lines = BufReader::new(client).lines();
        let mut authed = false;
        for _ in 0..3 {
            match tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await {
                Ok(Ok(Some(line))) => {
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if v.get("type").and_then(Value::as_str) == Some("hello")
                        && v.get("token").and_then(Value::as_str) == Some(token.as_str())
                    {
                        note.send(UiEvent::Status(format!(
                            "已连接 QQ hook（pid {}），等待会话就绪…",
                            v.get("pid").and_then(Value::as_i64).unwrap_or(0)
                        )));
                        authed = true;
                        break;
                    }
                }
                _ => break,
            }
        }
        if !authed {
            note.send(UiEvent::Status("握手失败：token 不匹配".into()));
            break;
        }

        let mut pending: HashMap<String, Pending> = HashMap::new();
        let mut stop = false;
        loop {
            let log_next = async {
                match log_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => None,
                }
            };
            tokio::select! {
                line = lines.next_line() => {
                    match line {
                        Ok(Some(line)) => {
                            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue; };
                            let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
                            if kind == "session_ready" {
                                let sid = loose_i64(v.get("self_id")).unwrap_or(0);
                                let nickname = v
                                    .get("nickname")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                match target_account {
                                    Some(t) if sid != 0 && sid != t => {
                                        note.send(UiEvent::Status(format!(
                                            "已连接账号 {sid}，不是固定账号 {t}，已忽略"
                                        )));
                                    }
                                    _ => {
                                        // 热附着路径也必须把账号交给宿主：OneBot 的
                                        // self_id / get_login_info 和直连 AstrBot 都依赖它。
                                        // 只发 Event/Status 会让登录后一直显示离线，直到
                                        // 第一条消息事件补上账号。
                                        if sid > 0 {
                                            note.send(UiEvent::Account {
                                                user_id: sid,
                                                nickname,
                                            });
                                        }
                                        note.send(UiEvent::Event {
                                            time: "--:--:--".into(),
                                            kind: "session_ready".into(),
                                            detail: format!("账号 {sid}"),
                                            target: None,
                                        });
                                        note.send(UiEvent::Status(format!("QQ 会话就绪（账号 {sid}）")));
                                    }
                                }
                                continue;
                            }
                            if kind == "action_result" {
                                let resp = v.get("response");
                                let ok = resp.and_then(|r| r.get("status")).and_then(Value::as_str) == Some("ok");
                                let msg = resp
                                    .and_then(|r| r.get("message"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("未知原因")
                                    .to_string();
                                let id = v.get("id").and_then(Value::as_str).unwrap_or("");
                                match pending.remove(id) {
                                    Some(Pending::Reply { reply, data }) => {
                                        if let Some(tx) = data {
                                            let _ = tx.send(resp.cloned().unwrap_or(Value::Null));
                                        }
                                        if let Some((mtype, sid, label)) = reply {
                                            note.send(UiEvent::ActionReply { mtype, id: sid, label, ok, message: msg });
                                        }
                                    }
                                    None if !ok => {
                                        note.send(UiEvent::Event {
                                            time: "--:--:--".into(),
                                            kind: "send.error".into(),
                                            detail: msg.clone(),
                                            target: None,
                                        });
                                        note.send(UiEvent::Status(format!("QQ 发送失败: {msg}")));
                                    }
                                    None => {}
                                }
                            } else if let Some(ev) = convert(&v) {
                                note.send(ev);
                            }
                        }
                        Ok(None) => {
                            note.send(UiEvent::Status("QQ 连接已断开，等待常驻 hook 重连…".into()));
                            break;
                        }
                        Err(e) => {
                            note.send(UiEvent::Status(format!("管道读取失败: {e}，等待重连…")));
                            break;
                        }
                    }
                }
                log = log_next => {
                    if let Some(line) = log {
                        let is_qq_log = line.contains("[INFO]")
                            || line.contains("[WARN]")
                            || line.contains("[ERROR]")
                            || line.contains("[DEBUG]");
                        if !is_qq_log {
                            note.send(UiEvent::Event {
                                time: "--:--:--".into(),
                                kind: "native".into(),
                                detail: line,
                                target: None,
                            });
                        }
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(BridgeCmd::Action { request, reply, data }) => {
                            let id = random_hex(16);
                            if pending.len() > 128 { pending.clear(); }
                            if reply.is_some() || data.is_some() {
                                pending.insert(id.clone(), Pending::Reply { reply, data });
                            }
                            let frame = json!({ "type": "action", "id": id, "request": request }).to_string() + "\n";
                            if let Err(e) = lines.get_mut().write_all(frame.as_bytes()).await {
                                pending.remove(&id);
                                note.send(UiEvent::Status(format!("动作发送失败: {e}")));
                                break;
                            }
                        }
                        Some(BridgeCmd::Shutdown) | None => {
                            note.send(UiEvent::Status("桥接已停止".into()));
                            stop = true;
                            break;
                        }
                    }
                }
            }
        }
        if stop {
            if let Some(mut si) = stdin.take() {
                let _ = std::io::Write::write_all(&mut si, b"shutdown\n");
                let _ = std::io::Write::write_all(&mut si, b"x");
            }
            break 'conn;
        }
        // 连接断了：不杀 QQ，也不重新注入；hook 会自己重连同一个固定管道。
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    if let Some(mut si) = stdin.take() {
        let _ = std::io::Write::write_all(&mut si, b"x");
    }
    if let Some(c) = child.take() {
        reap(c);
    }
}

/// 收尸注入器子进程：宽限 3 秒等它自己退出，没退就强杀回收。
/// 不收尸的话反复点「挂接 QQ」会不断起子进程且从不 wait。
fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        let _ = child.kill();
        let _ = child.wait();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recent_keys_同key只放行一次() {
        let mut k = RecentKeys::new();
        assert!(!k.duplicate("recall:1"));
        assert!(k.duplicate("recall:1"));
        assert!(!k.duplicate("recall:2"));
        for i in 0..300 {
            k.duplicate(&format!("k{i}"));
        }
        // 超过 256 窗口后旧 key 被淘汰，重新出现时还会放行
        assert!(!k.duplicate("recall:1"));
    }

    #[test]
    fn loose_i64_接受数字与字符串() {
        assert_eq!(loose_i64(Some(&json!(123))), Some(123));
        assert_eq!(loose_i64(Some(&json!("123"))), Some(123));
        assert_eq!(loose_i64(Some(&json!(" 456 "))), Some(456));
        assert_eq!(loose_i64(Some(&json!(12.0))), Some(12));
        assert_eq!(loose_i64(Some(&json!("abc"))), None);
        assert_eq!(loose_i64(None), None);
    }

    #[test]
    fn elements_info_标注艾特自己() {
        let els =
            json!([{"elementType":1,"textElement":{"content":"@猫猫","atType":2,"atUid":"999"}}]);
        assert_eq!(elements_info(&els, 999).0, "[@我]");
        assert_eq!(elements_info(&els, 999).2, vec![999]);
        let els = json!([{"elementType":1,"textElement":{"content":"@全体成员","atType":1}}]);
        assert_eq!(elements_info(&els, 999).0, "[@全体]");
        let els = json!([{"elementType":1,"textElement":{"content":"你好","atType":0}}]);
        assert_eq!(elements_info(&els, 999).0, "你好");
    }

    #[test]
    fn elements_info_抠图片路径() {
        let els = json!([
            {"elementType":2,"picElement":{"md5":"x"},"sourcePath":"C:\\cache\\a.jpg"},
            {"elementType":1,"textElement":{"content":"看图","atType":0}}
        ]);
        let (text, images, _) = elements_info(&els, 0);
        assert_eq!(text, "[图片]看图");
        assert_eq!(images, vec!["C:\\cache\\a.jpg".to_string()]);
    }

    #[test]
    fn convert_群号字符串也认() {
        let frame = json!({"type":"message","self":{"uin":"999"},"message":{
            "chatType":"2","peerUin":"20002","senderUin":"10001","msgTime":"1700000000",
            "elements":[{"elementType":1,"textElement":{"content":"hi","atType":0}}]}});
        match convert(&frame) {
            Some(UiEvent::Message {
                id, mtype, self_id, ..
            }) => {
                assert_eq!(id, 20002);
                assert_eq!(mtype, "group");
                assert_eq!(self_id, 999);
            }
            other => panic!("应当解析成消息，得到 {other:?}"),
        }
    }

    #[test]
    fn convert_优先昵称而不是账号() {
        let frame = json!({"type":"message","self":{"uin":"999"},"message":{
            "chatType":"1","senderUin":"10001","sendNickName":"小明","msgTime":"1700000000",
            "elements":[{"elementType":1,"textElement":{"content":"hi","atType":0}}]}});
        match convert(&frame) {
            Some(UiEvent::Message {
                from, mtype, id, ..
            }) => {
                assert_eq!(from, "小明");
                assert_eq!(mtype, "private");
                assert_eq!(id, 10001);
            }
            other => panic!("应当解析成消息，得到 {other:?}"),
        }
    }

    #[test]
    fn convert_会话就绪带账号() {
        let frame =
            json!({"type":"session_ready","self_id":"123456","services":["message","send_msg"]});
        match convert(&frame) {
            Some(UiEvent::Account { user_id, nickname }) => {
                assert_eq!(user_id, 123456);
                assert!(nickname.is_empty());
            }
            other => panic!("应当解析成账号事件，得到 {other:?}"),
        }
    }

    #[test]
    fn elements_to_segments_图片_at_引用() {
        let els = json!([
            {"elementType":1,"textElement":{"content":"看图 ","atType":0}},
            {"elementType":2,"picElement":{"sourcePath":"C:\\cache\\a.jpg"}},
            {"elementType":1,"textElement":{"content":"@小明","atType":2,"atUid":"10001"}},
            {"elementType":7,"replyElement":{"openqq":{"msgId":"42"}}}
        ]);
        let segs = elements_to_segments(&els, 999).unwrap();
        let arr = segs.as_array().unwrap();
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[0]["type"], "text");
        assert_eq!(arr[1]["type"], "image");
        assert_eq!(arr[1]["data"]["file"], "C:\\cache\\a.jpg");
        assert_eq!(arr[2]["type"], "at");
        assert_eq!(arr[2]["data"]["qq"], "10001");
        assert_eq!(arr[3]["type"], "reply");
        assert_eq!(arr[3]["data"]["id"], "42");
    }

    #[test]
    fn convert_消息带图片段不只占位文本() {
        let frame = json!({"type":"message","self":{"uin":"999"},"message":{
        "chatType":"2","peerUin":"20002","senderUin":"10001","msgTime":"1700000000",
        "elements":[
            {"elementType":2,"picElement":{"sourcePath":"C:\\cache\\a.jpg"}},
            {"elementType":1,"textElement":{"content":"@猫猫","atType":2,"atUid":"999"}}
        ]}});
        match convert(&frame) {
            Some(UiEvent::Message { raw, .. }) => {
                let arr = raw.as_array().unwrap();
                assert_eq!(arr[0]["type"], "image");
                assert_eq!(arr[1]["type"], "at");
            }
            other => panic!("应当解析成消息，得到 {other:?}"),
        }
    }

    #[test]
    fn convert_真实帧_图片_at_引用() {
        let fixture = include_str!("../../tests/fixtures/bridge-inbound.jsonl");
        let (mut image, mut at, mut reply) = (false, false, false);
        for line in fixture.lines() {
            let frame: Value = serde_json::from_str(line).unwrap();
            let Some(UiEvent::Message { raw, .. }) = convert(&frame) else {
                continue;
            };
            for seg in raw.as_array().unwrap() {
                match seg["type"].as_str().unwrap_or("") {
                    "image" => {
                        let file = seg["data"]["file"].as_str().unwrap_or("");
                        assert!(file.ends_with(".jpg"), "图片路径应保留：{file}");
                        image = true;
                    }
                    "at" => {
                        assert_eq!(seg["data"]["qq"], "10000001");
                        at = true;
                    }
                    "reply" => {
                        assert_eq!(seg["data"]["id"], "7715995352242658990");
                        reply = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(image && at && reply, "真实帧应同时解析出 image/at/reply");
    }

    #[test]
    fn convert_request_保留flag并补self() {
        let frame = json!({"type":"request","self":{"uin":"999"},"time":"1796520000","key":"friend:u_x:123",
            "event":{"request_type":"friend","user_id":"30000003","comment":"hi","flag":"f:u_x:123"}});
        let ev = convert(&frame).unwrap();
        let UiEvent::Raw(raw) = ev else {
            panic!("不是 Raw 事件")
        };
        assert_eq!(raw["post_type"], "request");
        assert_eq!(raw["request_type"], "friend");
        assert_eq!(raw["user_id"], 30000003i64);
        assert_eq!(raw["flag"], "f:u_x:123");
        assert_eq!(raw["self_id"], 999);
    }

    #[test]
    fn convert_戳一戳变notice_poke() {
        let frame = json!({"type":"message","self":{"uin":"999"},"message":{
            "chatType":2,"peerUin":"20000002","senderUin":"30000003","msgId":"123","msgTime":"1796520000",
            "poke":{"userUin":"30000003","targetUin":"10000001"},
            "elements":[{"elementType":8}]
        }});
        let ev = convert(&frame).unwrap();
        let UiEvent::Raw(raw) = ev else {
            panic!("不是 Raw 事件")
        };
        assert_eq!(raw["notice_type"], "notify");
        assert_eq!(raw["sub_type"], "poke");
        assert_eq!(raw["user_id"].as_i64(), Some(30000003));
        assert_eq!(raw["target_id"].as_i64(), Some(10000001));
        assert_eq!(raw["group_id"].as_i64(), Some(20000002));
    }

    #[test]
    fn convert_notice_群号字符串转整数() {
        let frame = json!({"type":"notice","self":{"uin":"999"},"time":"1796520000",
            "key":"recall:1","event":{"notice_type":"group_recall","group_id":"20000002","user_id":"10000001","operator_id":"30000003"}});
        let ev = convert(&frame).unwrap();
        let UiEvent::Raw(raw) = ev else {
            panic!("不是 Raw 事件")
        };
        assert_eq!(raw["post_type"], "notice");
        assert_eq!(raw["self_id"].as_i64(), Some(999));
        assert_eq!(raw["group_id"].as_i64(), Some(20000002));
        assert_eq!(raw["user_id"].as_i64(), Some(10000001));
        assert_eq!(raw["operator_id"].as_i64(), Some(30000003));
        assert_eq!(raw["openqq_key"], "recall:1");
    }

    #[test]
    fn convert_合并转发带openqq_ref() {
        let frame = json!({"type":"message","self":{"uin":"999"},"message":{
            "chatType":2,"peerUin":"20000002","senderUin":"30000003","senderUid":"30000003",
            "sendNickName":"添猫","msgId":"666","msgTime":"1796520000",
            "elements":[{"elementType":16,"multiForwardMsgElement":{"openqq":{
                "chatType":2,"peerUid":"20000002","root":"555","parent":"666"
            }}}]
        }});
        let ev = convert(&frame).unwrap();
        let UiEvent::Message { raw, .. } = ev else {
            panic!("不是消息事件")
        };
        assert_eq!(raw[0]["type"], "forward");
        assert_eq!(raw[0]["data"]["id"], "666");
        assert_eq!(raw[0]["data"]["openqq_ref"]["root"], "555");
        assert_eq!(raw[0]["data"]["openqq_ref"]["parent"], "666");
    }

    #[test]
    fn convert_中文事件帧截断不panic() {
        let frame = json!({"type":"notice.group_increase","time":"1700000000",
            "group_id":"20002","user_id":"10001",
            "note": "新增成员张三进入群聊".repeat(30)});
        for _ in 0..30 {
            let _ = convert(&frame); // 不 panic 即通过
        }
    }
}
