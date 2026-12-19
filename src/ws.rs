//! OneBot v11 WebSocket 客户端：后台线程 + 独立 tokio 运行时。
//! UI 线程通过 `WsCmd` 发指令，通过 `std::sync::mpsc::Receiver<UiEvent>` 收结果。

use crate::util::{clip, fmt_time};
use cpui::Waker;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, Sender, channel};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::tungstenite::Message;

/// 发送 UiEvent 并唤醒 UI 重绘。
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

/// 后台线程汇报给 UI 的事件。
#[derive(Debug)]
pub enum UiEvent {
    WsConnected(bool),
    Status(String),
    Message {
        time: String,
        from: String,
        text: String,
        /// "group" 或 "private"
        mtype: String,
        /// 群号或 QQ 号
        id: i64,
        /// 发送者 QQ 号（用于学习昵称）
        uid: i64,
        /// 机器人 / 本账号的 QQ 号，用于区分「自己发的」和「别人发的」
        self_id: i64,
        /// 消息 id（撤回用）
        msg_id: String,
        /// 消息里 @ 的目标 QQ 号
        ats: Vec<i64>,
        /// 消息里的图片（本地路径或 URL）
        images: Vec<String>,
        /// 合并转发卡片的原始 ARK JSON（非卡片消息为空串）
        card: String,
        /// 原始 `message` 字段（消息段数组或 CQ 串）。桥接通道拿不到，给 Null。
        /// OneBot 服务端转事件时要靠它保住 @ 和图片的位置，别用渲染后的 text 还原。
        raw: Value,
    },
    /// 会话名单（群列表 / 好友列表回包）：id → 名称
    Names {
        /// "group" 或 "private"
        mtype: &'static str,
        entries: Vec<(i64, String)>,
    },
    /// 登录账号就绪：桥接的 `session_ready` / WS 的 lifecycle。
    /// OneBot 服务端的 `get_login_info`、事件 `self_id` 都靠它。
    Account {
        user_id: i64,
        nickname: String,
    },
    /// 已经是 OneBot 形状的上游事件（notice / request）：原样交给服务端转发。
    Raw(Value),
    Event {
        time: String,
        kind: String,
        detail: String,
        /// 事件涉及的会话目标（"group"/"private"，群号或 QQ 号），可能没有
        target: Option<(&'static str, i64)>,
    },
    /// 插件动作的回执：动作执行完（成功或失败）后往发起会话回一条消息
    ActionReply {
        mtype: &'static str,
        id: i64,
        label: String,
        ok: bool,
        message: String,
    },
}

/// UI 发给后台线程的指令。
pub enum WsCmd {
    /// 向某个会话发送文本消息（CQ 码字符串，图片等也走这里）。
    Send {
        /// "group" 或 "private"
        mtype: &'static str,
        id: i64,
        text: String,
    },
    /// 直接下发 OneBot 动作（禁言 / 撤回 / 踢人…）。
    /// `reply` 是动作回执目标：成功 / 失败都往该会话回一条消息（None 只进事件流）。
    /// `data` 把上游回包原样交回 OneBot 服务端（要 message_id），插件用不到。
    Action {
        request: Value,
        reply: Option<(&'static str, i64, String)>,
        data: Option<tokio::sync::oneshot::Sender<Value>>,
    },
    Disconnect,
}

/// 启动后台连接线程，返回（事件接收端，指令发送端）。
pub fn start(
    url: String,
    token: String,
    waker: Waker,
) -> (Receiver<UiEvent>, UnboundedSender<WsCmd>) {
    let (tx, rx) = channel();
    let (cmd_tx, cmd_rx) = unbounded_channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(run(url, token, Notifier { tx, waker }, cmd_rx));
    });
    (rx, cmd_tx)
}

const MAX_PENDING: usize = 128;
type Receipt = (
    Option<(&'static str, i64, String)>,
    Option<tokio::sync::oneshot::Sender<Value>>,
);

fn fail_action((reply, data): Receipt, reason: &str) -> UiEvent {
    if let Some(data) = data {
        let _ = data.send(json!({"status":"failed","retcode":-1,"message":reason}));
    }
    match reply {
        Some((mtype, id, label)) => UiEvent::ActionReply {
            mtype,
            id,
            label,
            ok: false,
            message: reason.into(),
        },
        None => UiEvent::Status(reason.into()),
    }
}

async fn run(url: String, token: String, tx: Notifier, mut cmd_rx: UnboundedReceiver<WsCmd>) {
    // 断线期间缓存的待发消息：重连等待里收到的发送指令不能丢，连上后补发
    let mut queued: Vec<(&'static str, i64, String)> = Vec::new();
    'outer: loop {
        let mut full = url.trim().to_string();
        if !token.is_empty() {
            full.push_str(if full.contains('?') { "&" } else { "?" });
            full.push_str("access_token=");
            full.push_str(&token);
        }
        tx.send(UiEvent::Status(format!("正在连接 {full} …")));
        match tokio_tungstenite::connect_async(full.as_str()).await {
            Ok((ws, _)) => 'connected: {
                let (mut sink, mut stream) = ws.split();
                // 连接后立刻拉取群列表 / 好友列表，用于显示群名、昵称
                for action in ["get_group_list", "get_friend_list"] {
                    let req = json!({"action": action, "echo": action}).to_string();
                    let _ = sink.send(Message::Text(req.into())).await;
                }
                // 补发断线期间积压的消息：发不出去的留在队列里下次再补
                let mut failed = false;
                for item in std::mem::take(&mut queued) {
                    if failed {
                        queued.push(item);
                        continue;
                    }
                    let payload = frame_for(item.0, item.1, &item.2);
                    if sink.send(Message::Text(payload.into())).await.is_err() {
                        queued.push(item);
                        failed = true;
                    }
                }
                if failed {
                    tx.send(UiEvent::Status("补发积压消息失败，3 秒后重连".into()));
                    break 'connected;
                }
                tx.send(UiEvent::WsConnected(true));
                tx.send(UiEvent::Status("WebSocket 已连接".into()));
                // 带回执的动作：echo → 要回消息的会话。重连即失效，所以放在连接生命周期内
                let mut pending: std::collections::HashMap<
                    String,
                    (
                        Option<(&'static str, i64, String)>,
                        Option<tokio::sync::oneshot::Sender<Value>>,
                    ),
                > = std::collections::HashMap::new();
                let mut deadlines =
                    std::collections::HashMap::<String, tokio::time::Instant>::new();
                let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
                let mut echo_seq: u64 = 0;
                loop {
                    tokio::select! {
                        _ = timer.tick(), if !deadlines.is_empty() => {
                            let now = tokio::time::Instant::now();
                            deadlines.retain(|echo, until| {
                                if *until <= now {
                                    if let Some(r) = pending.remove(echo) {
                                        tx.send(fail_action(r, "动作回执超时"));
                                    }
                                    false
                                } else { pending.contains_key(echo) }
                            });
                        }
                        incoming = stream.next() => {
                            match incoming {
                                Some(Ok(Message::Text(t))) => {
                                    let raw = t.to_string();
                                    // 自己发的动作回包（带 echo）先摘出来，别混进事件流
                                    if let Some(done) = take_reply(&raw, &mut pending) {
                                        tx.send(done);
                                        continue;
                                    }
                                    forward(&tx, &raw);
                                }
                                Some(Ok(Message::Close(_))) => {
                                    tx.send(UiEvent::Status("连接已关闭，3 秒后重连".into()));
                                    break;
                                }
                                Some(Ok(_)) => {}
                                Some(Err(e)) => {
                                    tx.send(UiEvent::Status(format!("接收出错: {e}，3 秒后重连")));
                                    break;
                                }
                                None => {
                                    tx.send(UiEvent::Status("连接已关闭，3 秒后重连".into()));
                                    break;
                                }
                            }
                        }
                        cmd = cmd_rx.recv() => {
                            match cmd {
                                Some(WsCmd::Send { mtype, id, text }) => {
                                    let payload = frame_for(mtype, id, &text);
                                    if sink
                                        .send(Message::Text(payload.into()))
                                        .await
                                        .is_err()
                                    {
                                        // 这条不能丢：进待发队列，重连后补发
                                        queued.push((mtype, id, text));
                                        tx.send(UiEvent::Status(
                                            "发送失败，连接已断开，3 秒后重连".into(),
                                        ));
                                        break;
                                    }
                                }
                                Some(WsCmd::Action { request, reply, data }) => {
                                    // 带回执或要数据回传的动作打上 echo，回包在收流分支里配回；
                                    // 都不需要的（撤回等）照旧 fire-and-forget。
                                    let payload = if reply.is_some() || data.is_some() {
                                        echo_seq += 1;
                                        let echo = format!("openqq-{echo_seq}");
                                        if pending.len() >= MAX_PENDING {
                                            tx.send(fail_action((reply, data), "动作等待队列已满"));
                                            continue;
                                        }
                                        deadlines.insert(echo.clone(), tokio::time::Instant::now() + std::time::Duration::from_secs(30));
                                        pending.insert(echo.clone(), (reply, data));
                                        let mut req = request;
                                        if let Some(map) = req.as_object_mut() {
                                            map.insert("echo".into(), Value::String(echo));
                                        }
                                        req.to_string()
                                    } else {
                                        request.to_string()
                                    };
                                    if sink.send(Message::Text(payload.into())).await.is_err() {
                                        tx.send(UiEvent::Status("动作发送失败，3 秒后重连".into()));
                                        break;
                                    }
                                }
                                Some(WsCmd::Disconnect) | None => {
                                    tx.send(UiEvent::WsConnected(false));
                                    tx.send(UiEvent::Status("已断开连接".into()));
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
                tx.send(UiEvent::WsConnected(false));
                for receipt in pending.into_values() {
                    tx.send(fail_action(receipt, "连接中断，未收到动作回执"));
                }
            }
            Err(e) => {
                tx.send(UiEvent::Status(format!("连接失败: {e}")));
            }
        }
        // 3 秒后重连；期间的发送指令缓存到队列（连上后补发），断开指令则退出线程
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(WsCmd::Send { mtype, id, text }) => {
                            queued.push((mtype, id, text));
                        }
                        Some(WsCmd::Action { reply, data, .. }) => {
                            tx.send(fail_action((reply, data), "连接不可用，动作未发送"));
                        }
                        Some(WsCmd::Disconnect) | None => {
                            tx.send(UiEvent::Status("已断开连接".into()));
                            break 'outer;
                        }
                    }
                }
            }
        }
    }
}

/// 从一个 OneBot 回包里摘出动作回执：echo 命中我们自己发出去的 id 才算。
fn take_reply(
    raw: &str,
    pending: &mut std::collections::HashMap<
        String,
        (
            Option<(&'static str, i64, String)>,
            Option<tokio::sync::oneshot::Sender<Value>>,
        ),
    >,
) -> Option<UiEvent> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let echo = v.get("echo")?.as_str()?;
    if !echo.starts_with("openqq-") {
        return None;
    }
    let (reply, data) = pending.remove(echo)?;
    // 先把原始回包交给 OneBot 服务端（要 message_id 等 data），再走 UI 回执。
    // 内部 echo（openqq-N）不能漏给客户端：HTTP 的 echo 由协议层按请求回填。
    if let Some(tx) = data {
        let mut resp = v.clone();
        if let Some(obj) = resp.as_object_mut() {
            obj.remove("echo");
        }
        let _ = tx.send(resp);
    }
    let (mtype, id, label) = reply?;
    let retcode = v.get("retcode").and_then(Value::as_i64).unwrap_or(-1);
    let ok = v
        .get("status")
        .and_then(Value::as_str)
        .map(|s| s == "ok")
        .unwrap_or(retcode == 0);
    let message = v
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| v.get("wording").and_then(Value::as_str))
        .unwrap_or(if ok { "" } else { "上游没有给原因" })
        .to_string();
    Some(UiEvent::ActionReply {
        mtype,
        id,
        label,
        ok,
        message,
    })
}

/// 解析 OneBot 事件并转发给 UI；心跳事件直接丢弃。
fn forward(tx: &Notifier, raw: &str) {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    let post_type = v.get("post_type").and_then(Value::as_str).unwrap_or("");
    let time = v
        .get("time")
        .and_then(Value::as_i64)
        .map(fmt_time)
        .unwrap_or_else(|| "--:--:--".into());

    // 心跳太吵，不进事件流
    if post_type == "meta_event"
        && v.get("meta_event_type").and_then(Value::as_str) == Some("heartbeat")
    {
        return;
    }

    if post_type == "message" {
        let mtype = v
            .get("message_type")
            .and_then(Value::as_str)
            .unwrap_or("private")
            .to_string();
        let id = v
            .get(if mtype == "group" {
                "group_id"
            } else {
                "user_id"
            })
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let from = v
            .pointer("/sender/nickname")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| v.get("user_id").map(|u| u.to_string()))
            .unwrap_or_else(|| "未知".into());
        let text = v
            .get("raw_message")
            .or_else(|| v.get("message"))
            .map(value_to_text)
            .unwrap_or_default();
        // CQ 码里的 @ 与图片（撤回 / 表情包等插件要用）
        let (ats, images) = cq_extras(v.get("raw_message").or_else(|| v.get("message")));
        let uid = v.get("user_id").and_then(Value::as_i64).unwrap_or(0);
        let self_id = v.get("self_id").and_then(Value::as_i64).unwrap_or(0);
        let msg_id = v
            .get("message_id")
            .map(|m| m.to_string().trim_matches('"').to_string())
            .unwrap_or_default();
        tx.send(UiEvent::Message {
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
            // WS 通道没有原始 ARK 数据，卡片只能靠 QQ 桥接拿到
            card: String::new(),
            // 原始消息段留着给 OneBot 服务端转发，别丢 @ 和图片顺序
            raw: v.get("message").cloned().unwrap_or(Value::Null),
        });
    } else if v.get("status").is_some() {
        // API 回包：群 / 好友名单转成 Names，其余记入事件流
        match v.get("echo").and_then(Value::as_str).unwrap_or("") {
            "get_group_list" | "get_friend_list" => {
                let is_group = v.get("echo").and_then(Value::as_str) == Some("get_group_list");
                let entries = v
                    .pointer("/data")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|o| {
                                let id = o
                                    .get(if is_group { "group_id" } else { "user_id" })
                                    .and_then(Value::as_i64)?;
                                let name = o
                                    .get(if is_group { "group_name" } else { "nickname" })
                                    .and_then(Value::as_str)
                                    .map(str::to_string)?;
                                Some((id, name))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                tx.send(UiEvent::Names {
                    mtype: if is_group { "group" } else { "private" },
                    entries,
                });
            }
            _ => {
                // 按字符截断：字节级 truncate 切在半个汉字上会 panic，后台线程直接死
                let detail = clip(raw, 200);
                tx.send(UiEvent::Event {
                    time,
                    kind: "api.echo".into(),
                    detail,
                    target: None,
                });
            }
        }
    } else {
        // lifecycle 一类的 meta 事件带 self_id：顺手把登录账号交给宿主
        if post_type == "meta_event" {
            if let Some(sid) = v.get("self_id").and_then(Value::as_i64).filter(|s| *s > 0) {
                tx.send(UiEvent::Account {
                    user_id: sid,
                    nickname: String::new(),
                });
            }
        }
        let kind = if post_type.is_empty() {
            "api.echo".to_string()
        } else {
            // notice 事件的细分类在 notice_type，request 在 request_type，
            // message 类事件才是 sub_type。
            match v
                .get("sub_type")
                .or_else(|| v.get("notice_type"))
                .or_else(|| v.get("request_type"))
                .and_then(Value::as_str)
            {
                Some(sub) => format!("{post_type}.{sub}"),
                None => post_type.to_string(),
            }
        };
        let detail = clip(raw, 200);
        let target = v
            .get("group_id")
            .and_then(Value::as_i64)
            .map(|g| ("group", g))
            .or_else(|| {
                v.get("user_id")
                    .and_then(Value::as_i64)
                    .map(|u| ("private", u))
            });
        // notice / request 上游已经是 OneBot 形状，原样转给服务端
        if let Some(ev) = onebot_passthrough(post_type, &v) {
            tx.send(ev);
        }
        tx.send(UiEvent::Event {
            time,
            kind,
            detail,
            target,
        });
    }
}

/// WS 通道本来就是 OneBot：notice / request 不需要再翻译，直接透传。
fn onebot_passthrough(post_type: &str, v: &Value) -> Option<UiEvent> {
    match post_type {
        "notice" | "request" => Some(UiEvent::Raw(v.clone())),
        _ => None,
    }
}

fn value_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 从消息（CQ 字符串或消息段数组）里抠出 @ 目标与图片。
fn cq_extras(v: Option<&Value>) -> (Vec<i64>, Vec<String>) {
    let mut ats = Vec::new();
    let mut images = Vec::new();
    let Some(v) = v else {
        return (ats, images);
    };
    match v {
        Value::String(s) => {
            for seg in s.split("[CQ:").skip(1) {
                let Some(end) = seg.find(']') else { continue };
                let body = &seg[..end];
                let mut parts = body.split(',');
                let kind = parts.next().unwrap_or("");
                let params: std::collections::HashMap<&str, &str> =
                    parts.filter_map(|p| p.split_once('=')).collect();
                match kind {
                    "at" => {
                        if let Some(qq) = params.get("qq").and_then(|q| q.parse().ok()) {
                            ats.push(qq);
                        }
                    }
                    "image" => {
                        if let Some(f) = params.get("url").or_else(|| params.get("file")) {
                            images.push(cq_unescape(f));
                        }
                    }
                    _ => {}
                }
            }
        }
        Value::Array(arr) => {
            for seg in arr {
                let kind = seg.get("type").and_then(Value::as_str).unwrap_or("");
                let data = seg.get("data");
                match kind {
                    "at" => {
                        if let Some(qq) = data
                            .and_then(|d| d.get("qq"))
                            .and_then(Value::as_str)
                            .and_then(|q| q.parse().ok())
                        {
                            ats.push(qq);
                        }
                    }
                    "image" => {
                        if let Some(f) = data
                            .and_then(|d| d.get("url").or_else(|| d.get("file")))
                            .and_then(Value::as_str)
                        {
                            images.push(f.to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    (ats, images)
}

/// CQ 值反转义：, → ,　[ → [　] → ]　& → &
fn cq_unescape(s: &str) -> String {
    // CQ 实体（逗号/方括号的转义码）不写字面量，用拼接构造，避免被上游转义
    let ent = |num: &str| format!("&#{num};");
    let aent = format!("{}amp{}", 38 as char, 59 as char);
    s.replace(&ent("44"), ",")
        .replace(&ent("91"), "[")
        .replace(&ent("93"), "]")
        .replace(&aent, "&")
}

/// 构造 send_msg 动作帧（正常发送与断线补发共用）。
fn frame_for(mtype: &str, id: i64, text: &str) -> String {
    let params = if mtype == "group" {
        json!({"message_type": "group", "group_id": id, "message": text})
    } else {
        json!({"message_type": "private", "user_id": id, "message": text})
    };
    json!({"action": "send_msg", "params": params}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn full_queue_keeps_earlier_receipts_and_signals_disconnect() {
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}", listener.local_addr().unwrap());
            let (tx, events) = channel();
            let (cmd, rx) = unbounded_channel();
            let client = tokio::spawn(run(
                url,
                String::new(),
                Notifier {
                    tx,
                    waker: Waker::new(|| {}),
                },
                rx,
            ));
            let mut socket = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let mut replies = Vec::new();
            for _ in 0..=MAX_PENDING {
                let (data, reply) = tokio::sync::oneshot::channel();
                cmd.send(WsCmd::Action {
                    request: json!({"action":"probe"}),
                    reply: None,
                    data: Some(data),
                })
                .unwrap();
                replies.push(reply);
            }
            assert_eq!(replies.pop().unwrap().await.unwrap()["status"], "failed");
            for _ in 0..2 {
                socket.next().await.unwrap().unwrap();
            }
            for reply in replies {
                let msg = socket.next().await.unwrap().unwrap();
                let req: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                let response = json!({"status":"ok","echo":req["echo"]});
                socket
                    .send(Message::Text(response.to_string().into()))
                    .await
                    .unwrap();
                assert_eq!(reply.await.unwrap()["status"], "ok");
            }
            socket.close(None).await.unwrap();
            loop {
                if events
                    .try_iter()
                    .any(|ev| matches!(ev, UiEvent::WsConnected(false)))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
            cmd.send(WsCmd::Disconnect).unwrap();
            client.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn rejected_action_notifies_both_callers() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let ev = fail_action((Some(("group", 7, "test".into())), Some(tx)), "busy");
        assert!(matches!(
            ev,
            UiEvent::ActionReply {
                ok: false,
                id: 7,
                ..
            }
        ));
        assert_eq!(rx.blocking_recv().unwrap()["status"], "failed");
    }

    fn pending_with(
        data: Option<tokio::sync::oneshot::Sender<Value>>,
    ) -> std::collections::HashMap<
        String,
        (
            Option<(&'static str, i64, String)>,
            Option<tokio::sync::oneshot::Sender<Value>>,
        ),
    > {
        let mut m = std::collections::HashMap::new();
        m.insert("openqq-1".to_string(), (None, data));
        m
    }

    #[test]
    fn take_reply_把原始回包交给数据通道() {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let mut pending = pending_with(Some(tx));
        let raw = r#"{"status":"ok","retcode":0,"echo":"openqq-1","data":{"message_id":"7"}}"#;
        assert!(take_reply(raw, &mut pending).is_none());
        assert!(pending.is_empty());
        let got = rx.try_recv().unwrap();
        assert_eq!(got["data"]["message_id"], "7");
        // 内部 echo 不该漏给客户端
        assert!(got.get("echo").is_none());
    }

    #[test]
    fn take_reply_没有回执对象时不产出_ui_事件() {
        let mut pending = pending_with(None);
        let raw = r#"{"status":"ok","retcode":0,"echo":"openqq-1"}"#;
        assert!(take_reply(raw, &mut pending).is_none());
    }

    #[test]
    fn notice_原样透传给服务端() {
        let v = serde_json::json!({
            "post_type": "notice", "notice_type": "group_increase",
            "group_id": 1, "user_id": 2, "self_id": 999,
        });
        match onebot_passthrough("notice", &v) {
            Some(UiEvent::Raw(x)) => {
                assert_eq!(x["notice_type"], "group_increase");
                assert_eq!(x["self_id"], 999);
            }
            other => panic!("notice 应当透传，得到 {other:?}"),
        }
        let req = serde_json::json!({"post_type": "request", "request_type": "friend"});
        assert!(matches!(
            onebot_passthrough("request", &req),
            Some(UiEvent::Raw(_))
        ));
        assert!(onebot_passthrough("message", &v).is_none());
    }
}
