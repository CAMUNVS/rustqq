//! 旅游假期：`/旅游` 让机器人进入一段假期。
//!
//! 假期里只有 `/旅游` 这个命令能用，其它命令统一回一句“我在旅游啦”；
//! 每天晚上在群里寄一张明信片，并写一段第一人称旅行日记。
//! 出图 / 包装 / 卡面文案沿用「旅行明信片」插件的配置。

use super::postcard::{beijing_day_minute, parse_hm, today_str, Place, Postcard};
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write as IoWrite;
use std::path::PathBuf;

const DEFAULT_DAYS: i64 = 14;
const DEFAULT_TIME: &str = "21:30";
const DEFAULT_GROUP: i64 = 0;
const DEFAULT_REPLY: &str = "我在旅游啦～回来再聊。";
const DEFAULT_COOLDOWN: i64 = 300;
const DEFAULT_STAY: i64 = 3;

static VACATION_FIELDS: &[Field] = &[
    text(
        "days",
        "假期天数",
        "默认 14 天；也可以 /旅游 7 临时改",
        "14",
    ),
    text(
        "post_time",
        "每晚寄卡时间",
        "HH:MM（24 小时制），错过就当晚补一次",
        DEFAULT_TIME,
    ),
    text(
        "group",
        "发送群号",
        "只发这个群；填 0 关闭自动寄卡",
        "0",
    ),
    text(
        "reply",
        "假期自动回复",
        "假期里其它命令触发时回这句",
        DEFAULT_REPLY,
    ),
    text(
        "cooldown",
        "自动回复冷却秒",
        "同一群多久只回一次，避免刷屏",
        "300",
    ),
    text(
        "stay",
        "每个地方待几天",
        "行程按这个切分，默认 3 天",
        "3",
    ),
    boolean(
        "qzone",
        "同步到 QQ 空间",
        "需要先在设置页扫码登录空间；明信片正反面会一起发",
        true,
    ),
];

static VACATION_CMDS: &[Cmd] = &[Cmd {
    name: "旅游",
    aliases: &["travel", "trip"],
    usage: "/旅游 [天数|结束]",
    desc: "开始一段假期：每晚寄明信片，假期里只响应 /旅游",
    cooldown: 3,
}];

#[derive(Clone, Serialize, Deserialize, Default)]
struct Stop {
    #[serde(default)]
    name: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    hint: String,
    #[serde(default)]
    stay: i64,
}

impl Stop {
    fn place(&self) -> Place {
        Place {
            name: self.name.clone(),
            region: self.region.clone(),
            hint: self.hint.clone(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct VacationState {
    #[serde(default)]
    active: bool,
    /// 北京时间从 1970 起算的天数；0 = 还没开始
    #[serde(default)]
    start_day: i64,
    #[serde(default)]
    days: i64,
    #[serde(default)]
    stops: Vec<Stop>,
    /// 最近一次寄卡是哪一天，避免同一分钟重复发
    #[serde(default)]
    last_post_day: i64,
}

pub struct Vacation {
    enabled: bool,
    cfg: Cfg,
    state: VacationState,
    state_loaded: bool,
    daily: super::postcard::Daily,
    /// 假期自动回复的冷却：(会话类型, 会话号) → 上次回复时间
    cooldowns: HashMap<(String, i64), std::time::Instant>,
    dirty: bool,
}

impl Default for Vacation {
    fn default() -> Self {
        Self {
            enabled: false,
            cfg: Cfg::default(),
            state: VacationState::default(),
            state_loaded: false,
            daily: Default::default(),
            cooldowns: HashMap::new(),
            dirty: false,
        }
    }
}

fn cfg_text(cfg: &Cfg, key: &str, def: &str) -> String {
    let v = cfg.s(key).trim();
    if v.is_empty() {
        def.to_string()
    } else {
        v.to_string()
    }
}

fn cfg_num(cfg: &Cfg, key: &str, def: i64) -> i64 {
    cfg.s(key).trim().parse().unwrap_or(def)
}

fn state_path() -> PathBuf {
    crate::util::app_dir()
        .join("data")
        .join("vacation-state.json")
}

fn diary_path() -> PathBuf {
    crate::util::app_dir()
        .join("data")
        .join("vacation-diary.jsonl")
}

fn load_state_file() -> Option<VacationState> {
    let text = std::fs::read_to_string(state_path()).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_state_file(state: &VacationState) {
    if let Ok(text) = serde_json::to_string_pretty(state) {
        let _ = crate::util::write_file_sync(state_path(), text);
    }
}

fn now_day() -> i64 {
    beijing_day_minute().0
}

fn clip(s: &str, max: usize) -> String {
    let t: String = s.chars().take(max).collect();
    t.trim().to_string()
}

fn next_rand(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed
}

fn shuffle<T>(list: &mut Vec<T>, seed: u64) {
    let mut s = seed | 1;
    for i in (1..list.len()).rev() {
        let j = (next_rand(&mut s) % (i as u64 + 1)) as usize;
        list.swap(i, j);
    }
}

/// 按“同一国家优先”挑地点，再把天数按 `stay` 切开。
/// 例：14 天 / 每个地方 3 天 → 5 个地方，[3,3,3,3,2]。
fn build_plan(places: Vec<Place>, days: i64, stay: i64, seed: u64) -> Vec<Stop> {
    let days = days.clamp(1, 60);
    let stay = stay.clamp(1, 7);
    let needed = ((days + stay - 1) / stay).max(1) as usize;

    let mut by_region: HashMap<String, Vec<Place>> = HashMap::new();
    for p in places {
        if !p.region.trim().is_empty() {
            by_region.entry(p.region.clone()).or_default().push(p);
        }
    }
    let mut candidates: Vec<Vec<Place>> = by_region
        .values()
        .filter(|v| v.len() >= needed)
        .cloned()
        .collect();
    // 排序让同一个 seed 每次挑到同一组，方便测试和复现
    candidates.sort_by(|a, b| a[0].name.cmp(&b[0].name));
    let mut pool = if candidates.is_empty() {
        // 没有哪个国家凑得够：退回全球池子，仍然尽量不重复
        let mut all: Vec<Place> = Vec::new();
        for p in by_region.values() {
            all.extend(p.clone());
        }
        all
    } else {
        candidates[(seed as usize) % candidates.len()].clone()
    };
    if pool.is_empty() {
        return vec![Stop {
            name: "某个地方".into(),
            region: String::new(),
            hint: String::new(),
            stay: days,
        }];
    }
    shuffle(&mut pool, seed);
    let n = needed.min(pool.len()).max(1);
    let base = days / n as i64;
    let rem = days % n as i64;
    pool.into_iter()
        .take(n)
        .enumerate()
        .map(|(i, p)| Stop {
            name: p.name,
            region: p.region,
            hint: p.hint,
            stay: base + if (i as i64) < rem { 1 } else { 0 },
        })
        .collect()
}

/// 读最近几条日记，给模型做“别写重了”的上下文。
fn recent_diaries(n: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(diary_path()) else {
        return vec![];
    };
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(t) = v.get("text").and_then(Value::as_str) {
            if !t.trim().is_empty() {
                out.push(t.trim().to_string());
            }
        }
        if out.len() >= n {
            break;
        }
    }
    out.reverse();
    out
}

fn append_diary(day: i64, date: &str, place: &str, text: &str) {
    let line = json!({
        "day": day,
        "date": date,
        "place": place,
        "text": text,
    })
    .to_string();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(diary_path())
    {
        let _ = writeln!(f, "{line}");
    }
}

fn write_diary(
    base: &str,
    key: &str,
    model: &str,
    who: &str,
    place: &Place,
    day: i64,
    total: i64,
    stay_day: i64,
    date: &str,
) -> String {
    let recent = recent_diaries(2);
    if !key.trim().is_empty() && !base.trim().is_empty() {
        let system = format!(
            "你在扮演{who}，一个人在外面旅行，写给朋友看旅行日记。\n\
             要求：第一人称；80~140 个汉字；写今天遇到的一件具体小事、一个画面或一点小情绪；\
             不要总结全文，不要写“这是一段旅程”这类套话，不要提 AI、模型、提示词。"
        );
        let mut spot = place.name.clone();
        if !place.region.trim().is_empty() {
            spot.push('，');
            spot.push_str(place.region.trim());
        }
        let user = format!(
            "地点：{spot}\n画面提示：{}\n今天：第 {day}/{total} 天，在这个地方待的第 {stay_day} 天\n日期：{date}\n前几天写过：{}",
            place.hint.trim(),
            if recent.is_empty() {
                "（还没有）".to_string()
            } else {
                recent.join(" / ")
            }
        );
        if let Ok(raw) =
            crate::llm::ask_simple(base.trim(), key.trim(), model.trim(), &system, &user)
        {
            let t = clip(&raw, 220);
            if !t.is_empty() {
                return t;
            }
        }
    }
    // 没有 Key 或模型失败：给一段不空洞的兜底
    format!(
        "在{}待的第 {} 天。{}风从街角绕过来，走了很远的路，鞋底都热了。傍晚找了个台阶坐下，忽然很想把这一刻寄给你。",
        place.name,
        stay_day,
        if place.region.trim().is_empty() {
            String::new()
        } else {
            format!("{}的", place.region.trim())
        }
    )
}

impl Vacation {
    fn refresh_state(&mut self) {
        if self.state_loaded {
            return;
        }
        self.state = load_state_file().unwrap_or_default();
        self.state_loaded = true;
    }

    fn save(&self) {
        save_state_file(&self.state);
    }

    fn day_index(&self) -> i64 {
        if self.state.start_day <= 0 {
            0
        } else {
            now_day() - self.state.start_day + 1
        }
    }

    /// 当前在第几个地方，以及这个地方从第几天开始。
    fn current_stop(&self) -> Option<(&Stop, i64)> {
        let day = self.day_index();
        let mut start = 1;
        for s in &self.state.stops {
            let end = start + s.stay.max(1) - 1;
            if day >= start && day <= end {
                return Some((s, start));
            }
            start = end + 1;
        }
        None
    }

    fn status(&self) -> String {
        if !self.state.active {
            return "现在没在旅游。发 /旅游 开始一段假期。".into();
        }
        let day = self.day_index();
        match self.current_stop() {
            Some((s, _)) => format!(
                "我在旅游啦！第 {}/{} 天，在{}（{}）。今晚 {} 寄明信片。",
                day,
                self.state.days,
                s.name,
                s.region,
                cfg_text(&self.cfg, "post_time", DEFAULT_TIME)
            ),
            None => format!("我在旅游啦！第 {}/{} 天。", day, self.state.days),
        }
    }

    fn start_trip(&mut self, days: i64) -> String {
        let days = days.clamp(1, 60);
        let p = Postcard::configured();
        let places = p.places();
        let stay = cfg_num(&self.cfg, "stay", DEFAULT_STAY).clamp(1, 7);
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let stops = build_plan(places, days, stay, seed);
        self.state = VacationState {
            active: true,
            start_day: now_day(),
            days,
            stops,
            last_post_day: 0,
        };
        self.state_loaded = true;
        self.save();
        let first = self
            .state
            .stops
            .first()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "某个地方".into());
        format!(
            "出发了！这次 {days} 天，第一站：{first}。每晚 {} 寄一张明信片，路上见。",
            cfg_text(&self.cfg, "post_time", DEFAULT_TIME)
        )
    }

    fn end_trip(&mut self) -> String {
        if !self.state.active {
            return "现在没在旅游。".into();
        }
        self.state.active = false;
        self.save();
        "旅行结束，回来了。".into()
    }

    fn expire(&mut self) -> bool {
        if self.state.active && self.day_index() > self.state.days {
            self.state.active = false;
            self.save();
            return true;
        }
        false
    }

    fn change_days(&mut self, days: i64) -> String {
        let days = days.clamp(1, 60);
        if !self.state.active {
            return self.start_trip(days);
        }
        let day = self.day_index();
        if day > days {
            self.state.active = false;
            self.save();
            return format!("假期缩到 {days} 天，今天就结束了。回来了。");
        }
        let mut left = days;
        self.state.stops.retain_mut(|stop| {
            if left == 0 {
                return false;
            }
            stop.stay = stop.stay.clamp(1, left);
            left -= stop.stay;
            true
        });
        if left > 0 {
            let stay = cfg_num(&self.cfg, "stay", DEFAULT_STAY).clamp(1, 7);
            let places = Postcard::configured().places();
            self.state
                .stops
                .extend(build_plan(places, left, stay, now_day() as u64));
        }
        self.state.days = days;
        self.save();
        format!("假期改成 {days} 天，今天第 {day} 天。")
    }
}

impl Plugin for Vacation {
    fn id(&self) -> &'static str {
        "vacation"
    }
    fn name(&self) -> &'static str {
        "旅游假期"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "发 /旅游 开始假期：每晚寄明信片，假期里只响应 /旅游"
    }
    fn mark(&self) -> &'static str {
        "旅"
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
        VACATION_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        VACATION_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(
        &mut self,
        _ctx: &MsgCtx,
        _cmd: &str,
        args: &str,
        _view: &HostView,
    ) -> Vec<Out> {
        self.refresh_state();
        self.expire();
        let a = args.trim();
        if a.is_empty() {
            return if self.state.active {
                vec![Out::text(self.status())]
            } else {
                let days = cfg_num(&self.cfg, "days", DEFAULT_DAYS);
                vec![Out::text(self.start_trip(days))]
            };
        }
        match a {
            "结束" | "停止" | "end" => vec![Out::text(self.end_trip())],
            "状态" | "status" => vec![Out::text(self.status())],
            _ => match a.parse::<i64>() {
                Ok(n) => vec![Out::text(self.change_days(n))],
                Err(_) => vec![Out::text("用法：/旅游、/旅游 7、/旅游 结束、/旅游 状态")],
            },
        }
    }

    fn intercept_command(
        &mut self,
        ctx: &MsgCtx,
        name: &str,
        _args: &str,
    ) -> Option<Vec<Out>> {
        self.refresh_state();
        self.expire();
        if !self.state.active || VACATION_CMDS[0].matches(name) {
            return None;
        }
        let key = (ctx.mtype.to_string(), ctx.id);
        let cd = cfg_num(&self.cfg, "cooldown", DEFAULT_COOLDOWN).clamp(0, 3600) as u64;
        if cd > 0 {
            if let Some(t) = self.cooldowns.get(&key) {
                if t.elapsed().as_secs() < cd {
                    // 冷却中：静默拦住，命令不执行，也不再刷屏
                    return Some(vec![]);
                }
            }
            self.cooldowns.insert(key, std::time::Instant::now());
            if self.cooldowns.len() > 1024 {
                self.cooldowns.retain(|_, v| v.elapsed().as_secs() < 3600);
            }
        }
        Some(vec![Out::text(cfg_text(
            &self.cfg,
            "reply",
            DEFAULT_REPLY,
        ))])
    }

    fn on_tick(&mut self) -> Vec<(i64, Out)> {
        self.refresh_state();
        if !self.state.active {
            return vec![];
        }
        let group = cfg_num(&self.cfg, "group", DEFAULT_GROUP);
        let expired = self.expire();
        if group <= 0 {
            return vec![];
        }
        let day = self.day_index();
        if expired {
            return vec![(
                group,
                Out::text(format!("{} 天旅行结束，回家了。", self.state.days)),
            )];
        }
        if day < 1 {
            return vec![];
        }
        let Some(target) = parse_hm(&cfg_text(&self.cfg, "post_time", DEFAULT_TIME)) else {
            return vec![];
        };
        let (today, minute) = beijing_day_minute();
        if minute < target || self.state.last_post_day == today || self.daily.blocked(today) {
            return vec![];
        }
        let Some((stop, stop_start)) = self
            .current_stop()
            .map(|(s, start)| (s.clone(), start))
        else {
            return vec![];
        };

        let p = Postcard::configured();
        let who = cfg_text(p.cfg(), "who", "小满");
        let base = p.cfg().s("llm_base").trim().to_string();
        let key = p.cfg().s("llm_key").trim().to_string();
        let model = cfg_text(p.cfg(), "llm_model", "deepseek-chat");
        let place = stop.place();
        let stay_day = day - stop_start + 1;
        let total = self.state.days;
        let date = today_str();
        let label = "旅行明信片".to_string();
        let qzone_on = self.cfg.b("qzone");

        let task = Out::Task {
            label,
            job: Box::new(move || -> Result<Out, String> {
                let card = p.render(&place)?;
                let diary = write_diary(
                    &base, &key, &model, &who, &place, day, total, stay_day, &date,
                );
                append_diary(day, &date, &place.name, &diary);
                let images = card.images.clone();
                let credit = card.credit.trim().to_string();
                let mut segs = vec![Segment::Text(diary.clone())];
                segs.extend(images.iter().cloned().map(Segment::Image));
                if !credit.is_empty() {
                    segs.push(Segment::Text(format!("图源：{credit}")));
                }
                let group_out = Out::Msg(segs);
                if qzone_on {
                    let qzone_content = if credit.is_empty() {
                        diary.clone()
                    } else {
                        format!("{diary}\n\n图源：{credit}")
                    };
                    Ok(Out::Batch(vec![
                        group_out,
                        Out::Action {
                            request: json!({
                                "action": "qzone_publish",
                                "params": {"content": qzone_content, "images": images}
                            }),
                            reply: Some(("group", group, "空间明信片".into())),
                        },
                    ]))
                } else {
                    Ok(group_out)
                }
            }),
        };
        let path = crate::util::app_dir().join("data/vacation-last-day.txt");
        self.daily
            .schedule(today, path, task)
            .map(|out| vec![(group, out)])
            .unwrap_or_default()
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("假期的出图、包装、卡面文案沿用「旅行明信片」插件的配置，不用在这里再填一遍。")
            .text_sm()
            .muted();
        ui.text("发 /旅游 开始；/旅游 7 改天数；/旅游 结束 提前回来；/旅游 状态 看第几天。")
            .text_sm()
            .muted();
        ui.text("行程按「每个地方待几天」切，优先在同一个国家里挑点。")
            .text_sm()
            .muted();
        ui.text("每晚到点发群号；错过时间会当晚补一次，同一天只发一次。")
            .text_sm()
            .muted();
    }

    fn take_dirty(&mut self) -> bool {
        self.dirty
    }
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        let fields = self.fields();
        self.cfg.ensure(fields);
    }
    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str, region: &str) -> Place {
        Place {
            name: name.into(),
            region: region.into(),
            hint: String::new(),
        }
    }

    #[test]
    fn 十四天行程加起来正好十四天() {
        let places = vec![
            place("A", "甲"),
            place("B", "甲"),
            place("C", "甲"),
            place("D", "甲"),
            place("E", "甲"),
            place("F", "乙"),
        ];
        let plan = build_plan(places, 14, 3, 42);
        assert_eq!(plan.len(), 5);
        assert_eq!(plan.iter().map(|s| s.stay).sum::<i64>(), 14);
        assert!(plan.iter().all(|s| s.region == "甲"));
    }

    #[test]
    fn 七天行程不会切出零天的站() {
        let places: Vec<Place> = (0..6).map(|i| place(&format!("P{i}"), "甲")).collect();
        let plan = build_plan(places, 7, 3, 7);
        assert_eq!(plan.iter().map(|s| s.stay).sum::<i64>(), 7);
        assert!(plan.iter().all(|s| s.stay >= 1));
    }

    #[test]
    fn 天数解析与改假期的边界() {
        let mut v = Vacation::default();
        v.cfg.ensure(VACATION_FIELDS);
        assert_eq!(cfg_num(&v.cfg, "days", 14), 14);
        v.cfg.set("days", json!("21"));
        assert_eq!(cfg_num(&v.cfg, "days", 14), 21);
        v.cfg.set("days", json!("不是数字"));
        assert_eq!(cfg_num(&v.cfg, "days", 14), 14);
    }

    #[test]
    fn 假期里别的命令被拦下而旅游放行() {
        let mut v = Vacation::default();
        v.cfg.ensure(VACATION_FIELDS);
        v.state_loaded = true;
        v.state = VacationState {
            active: true,
            start_day: now_day(),
            days: 14,
            stops: vec![Stop {
                name: "京都".into(),
                region: "日本".into(),
                hint: "torii".into(),
                stay: 3,
            }],
            last_post_day: 0,
        };
        let ctx = MsgCtx {
            mtype: "group",
            id: 100,
            uid: 200,
            name: "tester".into(),
            self_id: 200,
            mine: false,
            at_me: false,
            ats: vec![],
            images: vec![],
            card: String::new(),
            msg_id: "1".into(),
        };
        assert!(v.intercept_command(&ctx, "签到", "").is_some());
        assert!(v.intercept_command(&ctx, "旅游", "").is_none());
        assert!(v.intercept_command(&ctx, "travel", "").is_none());
    }

    #[test]
    #[ignore = "会改 RUSTQQ_HOME，单独运行"]
    fn 假期完整交互流程() {
        let home = std::env::temp_dir().join(format!("rustqq-vacation-e2e-{}", std::process::id()));
        let old_home = std::env::var_os("RUSTQQ_HOME");
        unsafe { std::env::set_var("RUSTQQ_HOME", &home) };
        std::fs::create_dir_all(home.join("data")).unwrap();
        let places = r#"[{"name":"京都","region":"日本"},{"name":"奈良","region":"日本"}]"#;
        std::fs::write(
            home.join("data").join("postcard.json"),
            serde_json::json!({ "places": places }).to_string(),
        )
        .unwrap();

        let ctx = MsgCtx {
            mtype: "group",
            id: 100,
            uid: 200,
            name: "tester".into(),
            self_id: 200,
            mine: false,
            at_me: false,
            ats: vec![],
            images: vec![],
            card: String::new(),
            msg_id: "1".into(),
        };
        let view = HostView {
            cmds: &[],
            last_image: None,
            chan: "",
        };
        let texts = |outs: &[Out]| -> String {
            outs.iter()
                .filter_map(|o| match o {
                    Out::Msg(segs) => Some(
                        segs.iter()
                            .filter_map(|s| match s {
                                Segment::Text(t) => Some(t.clone()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join(""),
                    ),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let mut v = Vacation::default();
        v.cfg.ensure(VACATION_FIELDS);
        let start = texts(&v.on_command(&ctx, "旅游", "", &view));
        assert!(start.contains("出发了"), "start={start}");
        assert!(std::fs::metadata(home.join("data").join("vacation-state.json")).is_ok());
        assert!(v.state.active);
        assert_eq!(v.state.days, 14);
        assert_eq!(v.state.stops.iter().map(|s| s.stay).sum::<i64>(), 14);

        assert!(
            v.state
                .stops
                .iter()
                .all(|s| matches!(s.name.as_str(), "京都" | "奈良"))
        );
        let status = texts(&v.on_command(&ctx, "旅游", "状态", &view));
        assert!(status.contains("第 1/14 天"), "status={status}");

        let changed = texts(&v.on_command(&ctx, "旅游", "7", &view));
        assert!(changed.contains("7 天"), "changed={changed}");
        assert_eq!(v.state.stops.iter().map(|s| s.stay).sum::<i64>(), 7);
        v.change_days(14);
        v.state.start_day = now_day() - 13;
        assert!(v.current_stop().is_some());
        v.state.start_day -= 1;
        v.cfg.set("group", json!("0"));
        assert!(v.on_tick().is_empty());
        assert!(!v.state.active);
        v.start_trip(7);
        assert_eq!(v.state.days, 7);

        let end = texts(&v.on_command(&ctx, "旅游", "结束", &view));
        assert!(end.contains("旅行结束"), "end={end}");
        assert!(!v.state.active);
        let saved: VacationState = serde_json::from_str(
            &std::fs::read_to_string(home.join("data").join("vacation-state.json")).unwrap(),
        )
        .unwrap();
        assert!(!saved.active);

        match old_home {
            Some(h) => unsafe { std::env::set_var("RUSTQQ_HOME", h) },
            None => unsafe { std::env::remove_var("RUSTQQ_HOME") },
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn 状态能落盘再读回() {
        let state = VacationState {
            active: true,
            start_day: 20_800,
            days: 14,
            stops: vec![Stop {
                name: "京都".into(),
                region: "日本".into(),
                hint: "torii".into(),
                stay: 3,
            }],
            last_post_day: 20_800,
        };
        let text = serde_json::to_string(&state).unwrap();
        let back: VacationState = serde_json::from_str(&text).unwrap();
        assert!(back.active);
        assert_eq!(back.stops[0].name, "京都");
        assert_eq!(back.stops[0].stay, 3);
    }
}
