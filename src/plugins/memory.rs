//! 长期记忆：按会话攒"关于对方的事"，下次聊天挑相关的塞进 system。
//!
//! 数据直接存 `data/memory.json`（和插件配置同一个文件，人可以打开看、也可以手改），
//! 结构：{"sessions": {"group:123": [{"text": "...", "who": "...", "ts": 0, "auto": true}]}}
//! 每次写入都整份原子替换（util::write_file_async），不会写一半断电留半截。
//! 检索还是零依赖的字符 2-gram：中文按相邻两字，英文按单词，算覆盖率而不是绝对值。

use super::*;
use cpui::Ui;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone)]
pub struct MemItem {
    /// 原句（截断到 80 字）
    pub text: String,
    /// 谁说的（群名片 / 昵称），注入时带上，避免张冠李戴
    pub who: String,
    /// unix 秒
    pub ts: i64,
    /// 自动抓的还是 /记住 手动记的
    pub auto: bool,
}

impl MemItem {
    fn to_json(&self) -> Value {
        json!({"text": self.text, "who": self.who, "ts": self.ts, "auto": self.auto})
    }

    fn from_json(v: &Value) -> Option<MemItem> {
        let text = v.get("text").and_then(Value::as_str)?.trim().to_string();
        if text.is_empty() {
            return None;
        }
        Some(MemItem {
            text,
            who: v
                .get("who")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            ts: v.get("ts").and_then(Value::as_i64).unwrap_or(0),
            auto: v.get("auto").and_then(Value::as_bool).unwrap_or(true),
        })
    }
}

pub struct Memory {
    enabled: bool,
    cfg: Cfg,
    /// 会话键（"group:123" / "private:456"）→ 条目，按时间从旧到新
    sessions: HashMap<String, Vec<MemItem>>,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            enabled: true,
            cfg: Cfg::default(),
            sessions: HashMap::new(),
        }
    }
}

static MEM_FIELDS: &[Field] = &[
    boolean(
        "auto",
        "自动记事",
        "抓到「我叫 / 我喜欢 / 我住」这类自述就记一条",
        true,
    ),
    int("keep", "每会话最多记", "超了丢最旧的", 200, 10, 2000, "条"),
    int("inject", "每次注入", "挑几条给大模型参考", 3, 0, 10, "条"),
    boolean("recent", "没相关记忆时", "带上最近几条，保持对话连贯", true),
];

static MEM_CMDS: &[Cmd] = &[
    Cmd {
        name: "记住",
        aliases: &["remember"],
        usage: "/记住 <内容>",
        desc: "让机器人记住一件事",
        cooldown: 2,
    },
    Cmd {
        name: "记忆",
        aliases: &["mem"],
        usage: "/记忆 · /忘掉 <关键词>",
        desc: "看看记住了什么",
        cooldown: 2,
    },
    Cmd {
        name: "忘掉",
        aliases: &["forget"],
        usage: "/忘掉 <关键词> · /忘掉 全部",
        desc: "删掉记忆",
        cooldown: 2,
    },
];

/// 自述信号词：命中才自动记。
const CUES: &[&str] = &[
    "我叫",
    "我是",
    "我的名字",
    "我喜欢",
    "我爱",
    "我住",
    "我家",
    "我在",
    "我生日",
    "我今年",
    "我养",
    "我玩",
    "我学",
    "我读",
    "我工作",
    "我上班",
    "我讨厌",
    "我怕",
];

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn key_of(mtype: &str, id: i64) -> String {
    format!("{mtype}:{id}")
}

/// 中文 2-gram + 英文单词。
fn grams(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = s
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
        .collect();
    for w in chars.windows(2) {
        out.push(w.iter().collect());
    }
    for w in s.split(|c: char| !c.is_alphanumeric()) {
        let w = w.trim();
        if w.len() >= 2 && w.chars().all(|c| c.is_ascii_alphanumeric()) {
            out.push(w.to_lowercase());
        }
    }
    out
}

/// 相关度：query 的 gram 有多少比例出现在记忆里（0~1），点名到人再补一点。
fn score(query: &str, item: &str, who: &str) -> f32 {
    let q = grams(query);
    if q.is_empty() {
        return 0.0;
    }
    let hg = grams(&item.to_lowercase());
    let hit = q.iter().filter(|g| hg.iter().any(|h| h == *g)).count();
    let cover = hit as f32 / q.len() as f32;
    let named = if !who.is_empty() && query.contains(who) {
        0.25
    } else {
        0.0
    };
    cover + named
}

impl Memory {
    fn session(&self, mtype: &str, id: i64) -> String {
        key_of(mtype, id)
    }

    /// 记一条。返回是否真的有变化（决定要不要落盘）。
    fn push(&mut self, mtype: &str, id: i64, who: &str, text: &str, auto: bool) -> bool {
        let text: String = text.chars().take(80).collect();
        let t = text.trim();
        if t.chars().count() < 2 {
            return false;
        }
        let key = self.session(mtype, id);
        let list = self.sessions.entry(key).or_default();
        if list.iter().any(|i| i.text == t) {
            return false;
        }
        list.push(MemItem {
            text: t.to_string(),
            who: who.to_string(),
            ts: now_ts(),
            auto,
        });
        // 超限丢最旧的
        let keep = self.cfg.i("keep").max(10) as usize;
        if list.len() > keep {
            let cut = list.len() - keep;
            list.drain(0..cut);
        }
        true
    }

    /// 挑相关记忆：按覆盖率排，分数为 0 的再按"最近"补齐。
    fn recall(&self, mtype: &str, id: i64, query: &str) -> Vec<MemItem> {
        let n = self.cfg.i("inject").max(0) as usize;
        if n == 0 {
            return vec![];
        }
        let Some(all) = self.sessions.get(&self.session(mtype, id)) else {
            return vec![];
        };
        if all.is_empty() {
            return vec![];
        }
        let mut scored: Vec<(f32, &MemItem)> = all
            .iter()
            .map(|r| (score(query, &r.text, &r.who), r))
            .collect();
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1.ts.cmp(&a.1.ts))
        });
        let mut picked: Vec<MemItem> = scored
            .iter()
            .filter(|(s, _)| *s > 0.0)
            .take(n)
            .map(|(_, r)| (*r).clone())
            .collect();
        if picked.is_empty() && self.cfg.b("recent") {
            picked = all.iter().rev().take(n.min(2)).cloned().collect();
        }
        picked
    }

    /// 落盘：整份写 data/memory.json。
    fn persist(&self) {
        super::save_data("memory", &self.save());
    }

    fn render_list(&mut self, ui: &mut Ui<'_>, key: &str) {
        let items = self.sessions.get(key).cloned().unwrap_or_default();
        if items.is_empty() {
            ui.text("这个会话还没记过东西。").text_sm().muted();
            return;
        }
        let mut del: Option<usize> = None;
        // 倒序：最近记的排最上面
        for (i, it) in items.iter().enumerate().rev().take(30) {
            ui.row().w_fill().gap(6).children(|ui| {
                let who = if it.who.is_empty() {
                    String::new()
                } else {
                    format!("{}：", it.who)
                };
                ui.text(format!("{who}{}", it.text))
                    .text_sm()
                    .truncate();
                ui.spacer();
                if ui.button("删").ghost().clicked() {
                    del = Some(i);
                }
            });
        }
        if items.len() > 30 {
            ui.text(format!("（还有 {} 条，发 /记忆 看全部）", items.len() - 30))
                .text_sm()
                .muted();
        }
        if let Some(i) = del {
            if let Some(v) = self.sessions.get_mut(key) {
                if i < v.len() {
                    v.remove(i);
                }
            }
            self.persist();
        }
    }
}

impl Plugin for Memory {
    fn id(&self) -> &'static str {
        "memory"
    }
    fn name(&self) -> &'static str {
        "长期记忆"
    }
    fn version(&self) -> &'static str {
        "0.3.0"
    }
    fn desc(&self) -> &'static str {
        "记住群里聊过的个人信息，聊天时按相关度带上"
    }
    fn mark(&self) -> &'static str {
        "忆"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        MEM_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        MEM_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(&mut self, ctx: &MsgCtx, cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        match cmd {
            "记住" | "remember" => {
                let t = args.trim();
                if t.is_empty() {
                    return vec![Out::text("用法：/记住 我喜欢吃草莓")];
                }
                let who = if ctx.name.is_empty() {
                    format!("{}", ctx.uid)
                } else {
                    ctx.name.clone()
                };
                if self.push(ctx.mtype, ctx.id, &who, t, false) {
                    self.persist();
                }
                vec![Out::text("记下了。")]
            }
            "记忆" | "mem" => {
                let key = self.session(ctx.mtype, ctx.id);
                let items = self.sessions.get(&key).cloned().unwrap_or_default();
                if items.is_empty() {
                    return vec![Out::text(
                        "这个会话还没记过东西。发「/记住 xxx」或直接聊自己的事",
                    )];
                }
                let mut s = format!("这个会话记了 {} 条：\n", items.len());
                for r in items.iter().rev().take(20) {
                    let who = if r.who.is_empty() {
                        String::new()
                    } else {
                        format!("{}：", r.who)
                    };
                    s.push_str(&format!("· {who}{}\n", r.text));
                }
                if items.len() > 20 {
                    s.push_str("（只显示最近 20 条）");
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            "忘掉" | "forget" => {
                let k = args.trim();
                if k.is_empty() {
                    return vec![Out::text("用法：/忘掉 <关键词>，或者 /忘掉 全部")];
                }
                let key = self.session(ctx.mtype, ctx.id);
                let all = k == "全部" || k == "all";
                let Some(list) = self.sessions.get_mut(&key) else {
                    return vec![Out::text(format!("没有含「{k}」的记忆"))];
                };
                let before = list.len();
                if all {
                    list.clear();
                } else {
                    list.retain(|i| !i.text.contains(k));
                }
                let n = before - list.len();
                if list.is_empty() {
                    self.sessions.remove(&key);
                }
                if n == 0 {
                    vec![Out::text(format!("没有含「{k}」的记忆"))]
                } else {
                    self.persist();
                    vec![Out::text(format!("忘掉了 {n} 条"))]
                }
            }
            _ => vec![],
        }
    }

    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        if ctx.mine || !self.cfg.b("auto") {
            return vec![];
        }
        let t = text.trim();
        // 命令不记、太短太长不记
        if t.starts_with('/') || t.chars().count() < 4 || t.chars().count() > 80 {
            return vec![];
        }
        if !CUES.iter().any(|c| t.contains(c)) {
            return vec![];
        }
        let who = if ctx.name.is_empty() {
            format!("{}", ctx.uid)
        } else {
            ctx.name.clone()
        };
        if self.push(ctx.mtype, ctx.id, &who, t, true) {
            self.persist();
        }
        vec![]
    }

    fn memory_hint(&self, mtype: &str, id: i64, query: &str) -> Option<String> {
        let picked = self.recall(mtype, id, query);
        if picked.is_empty() {
            return None;
        }
        let mut s = String::from(
            "【你记得的事】下面是你之前记下的、跟这次对话有关的片段，自然地用，别逐条复述：\n",
        );
        for i in &picked {
            if i.who.is_empty() {
                s.push_str(&format!("- {}\n", i.text));
            } else {
                s.push_str(&format!("- {}：{}\n", i.who, i.text));
            }
        }
        Some(s.trim_end().to_string())
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        let g = self.cfg.group();
        ui.separator();
        ui.text("记忆内容").font_bold().text_sm();
        if g != 0 {
            let key = format!("group:{g}");
            let n = self.sessions.get(&key).map(|v| v.len()).unwrap_or(0);
            ui.text(format!("群 {g} 已记 {n} 条（群里的记忆按群共享）"))
                .text_sm()
                .muted();
            self.render_list(ui, &key);
        } else {
            let total: usize = self.sessions.values().map(|v| v.len()).sum();
            let groups = self
                .sessions
                .keys()
                .filter(|k| k.starts_with("group:"))
                .count();
            ui.text(format!("共 {total} 条，分布在 {groups} 个群 / 私聊里"))
                .text_sm()
                .muted();
            // 全局视角：把每个会话最近几条列出来，方便整体扫一眼
            let mut keys: Vec<String> = self
                .sessions
                .iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, _)| k.clone())
                .collect();
            keys.sort();
            for k in keys.into_iter().take(6) {
                let n = self.sessions.get(&k).map(|v| v.len()).unwrap_or(0);
                ui.text(format!("{k} · {n} 条")).text_sm().muted();
            }
            ui.text("（弹窗右上角「配置作用于」选某个群，就能看到并删那个群的条目）")
                .text_sm()
                .muted();
        }
        let path = super::data_path("memory");
        ui.text(format!("文件：{}", path.display()))
            .text_sm()
            .muted();
        ui.row().w_fill().gap(8).children(|ui| {
            if ui.button("复制文件路径").ghost().clicked() {
                ui.copy_text(&path.display().to_string());
            }
            ui.text("可以直接打开改，改完重启生效").text_sm().muted();
        });
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.sessions.clear();
        self.persist();
    }

    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        let mut map = serde_json::Map::new();
        for (k, list) in &self.sessions {
            if list.is_empty() {
                continue;
            }
            map.insert(
                k.clone(),
                Value::Array(list.iter().map(MemItem::to_json).collect()),
            );
        }
        v["sessions"] = Value::Object(map);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        self.sessions.clear();
        if let Some(map) = v.get("sessions").and_then(Value::as_object) {
            for (session, arr) in map {
                let Some(items) = arr.as_array() else {
                    continue;
                };
                let list: Vec<MemItem> = items.iter().filter_map(MemItem::from_json).collect();
                if !list.is_empty() {
                    self.sessions.insert(session.clone(), list);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Memory {
        let mut m = Memory::default();
        let fields = m.fields();
        m.cfg_mut().ensure(fields);
        m
    }

    #[test]
    fn 相关记忆排在前面() {
        let mut m = fresh();
        m.push("group", 90001, "小明", "我喜欢吃草莓", true);
        m.push("group", 90001, "小红", "我住在成都", true);
        let hit = m.recall("group", 90001, "你喜欢吃什么水果");
        assert_eq!(hit.len(), 1);
        assert!(hit[0].text.contains("草莓"));
    }

    #[test]
    fn 没有相关就取最近几条() {
        let mut m = fresh();
        m.push("group", 90002, "小明", "我喜欢吃草莓", true);
        m.push("group", 90002, "小红", "我住在成都", true);
        let hit = m.recall("group", 90002, "今天天气怎么样");
        assert!(!hit.is_empty());
        assert!(hit.iter().any(|i| i.text.contains("成都")));
    }

    #[test]
    fn 同一句不重复记且超限丢最旧() {
        let mut m = fresh();
        assert!(m.push("group", 90003, "a", "我喜欢猫", true));
        assert!(!m.push("group", 90003, "a", "我喜欢猫", true));
        assert_eq!(m.sessions.get("group:90003").unwrap().len(), 1);
        m.cfg_mut().set("keep", json!(10));
        for i in 0..15 {
            m.push("group", 90003, "a", &format!("第{i}句话我记住了"), true);
        }
        assert_eq!(m.sessions.get("group:90003").unwrap().len(), 10);
    }

    #[test]
    fn 提示词带上说话人() {
        let mut m = fresh();
        m.push("group", 90004, "小明", "我养了一只叫年糕的猫", true);
        let hint = m.memory_hint("group", 90004, "年糕最近怎么样").unwrap();
        assert!(hint.contains("小明：我养了一只叫年糕的猫"));
        assert!(hint.contains("你记得的事"));
    }

    #[test]
    fn 会话之间互不串() {
        let mut m = fresh();
        m.push("group", 90005, "a", "我喜欢猫", true);
        assert!(m.memory_hint("group", 90006, "猫").is_none());
    }

    #[test]
    fn 存盘读回() {
        let mut m = fresh();
        m.push("private", 90007, "阿鱼", "我生日是三月七号", false);
        let doc = m.save();
        let mut back = fresh();
        back.load(&doc);
        let items = back.sessions.get("private:90007").cloned().unwrap();
        assert_eq!(items.len(), 1);
        assert!(!items[0].auto);
        assert_eq!(items[0].who, "阿鱼");
    }
}
