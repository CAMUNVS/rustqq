//! 消息页：气泡列表、悬浮滚动条、回到底部 / 回到最新。
use crate::*;

/// 滚动条视觉宽度（逻辑像素）。
const THUMB_W: f32 = 4.0;
/// 滚动条命中区宽度：比视觉条宽得多，4px 的条很难点中。
const THUMB_HIT_W: f32 = 12.0;
/// thumb 最短长度，内容再长也不会缩成看不见的一条线。
const THUMB_MIN_H: f32 = 24.0;
/// 平时（没悬停）的滚动条不透明度：0.20 在白底上只有 1.5:1，看着像分隔线。
const THUMB_IDLE_ALPHA: f32 = 0.32;
/// 悬停 / 拖拽时的滚动条不透明度。
const THUMB_HOT_ALPHA: f32 = 0.62;
/// scroll_thumb 的动画槽位（消息页）。每个页面的槽位必须唯一，
/// 否则切页时悬停动画会从上一个页面继承过来。
const MSG_THUMB_SLOT: usize = 0;

/// 自绘滚动区的悬浮滚动条：可拖动、可点轨道翻页。
///
/// `pad` 与对应滚动区的内边距一致，`slot` 区分同页的多个滚动区（动画状态按槽位分开）。
/// `avoid` 是压在轨道上的按钮矩形，那一块不参与滚动条命中，避免抢点击。
pub(crate) fn scroll_thumb(
    ui: &mut Ui<'_>,
    scroll: &mut ChatScroll,
    info: &ScrollInfo,
    pad: f32,
    slot: usize,
    avoid: Option<cpui::Rect>,
) {
    // 内容没超出视口：没有滚动条；万一正在拖（比如内容突然变短）就收尾。
    if info.max_y <= 0.5 {
        scroll.end_drag();
        return;
    }
    let track_top = info.view.1 + pad;
    let track = (info.view.3 - 2.0 * pad).max(1.0);
    let thumb_h = (track * track / info.content_h.max(1.0))
        .max(THUMB_MIN_H)
        .min(track);
    let travel = (track - thumb_h).max(0.0);
    let thumb_top = travel * (info.y / info.max_y).clamp(0.0, 1.0);

    let hit_x0 = info.view.0 + info.view.2 - THUMB_HIT_W;
    let hit_x1 = info.view.0 + info.view.2;
    let pointer = ui.input().pointer;
    let pressed = ui.input().pressed;
    let down = ui.input().down;
    // 指针出窗口时是 None：命中测试一律按"不在"处理，绝不拿占位值去算比例。
    let py = pointer.map(|(_, y)| y);
    let in_x = pointer.is_some_and(|(px, _)| px >= hit_x0 && px <= hit_x1);
    let in_track = in_x && py.is_some_and(|y| y >= track_top && y <= track_top + track);
    let in_thumb = in_track
        && py.is_some_and(|y| y >= track_top + thumb_top && y <= track_top + thumb_top + thumb_h);
    let blocked = avoid.is_some_and(|r| {
        pointer.is_some_and(|(px, ppy)| {
            px >= r.x && px <= r.right() && ppy >= r.y && ppy <= r.bottom()
        })
    });

    if scroll.dragging() {
        if !down {
            // 松开（指针在不在窗口里都算松开）才结束拖拽。
            scroll.end_drag();
        } else {
            // 指针离开窗口时保持最后位置，不跳顶；回来之后接着跟。
            scroll.drag_to_opt(py, track_top, travel, info.max_y);
        }
        ui.request_repaint();
    } else if pressed && !blocked {
        if in_thumb {
            if let Some(y) = py {
                scroll.begin_drag(y - (track_top + thumb_top));
                ui.request_repaint();
            }
        } else if in_track {
            if let Some(y) = py {
                scroll.page_by(if y < track_top + thumb_top { -1.0 } else { 1.0 });
                ui.request_repaint();
            }
        }
    }

    // 悬停 / 拖拽时加深加宽；平时留一条淡的，不看鼠标位置也知道这里能滚。
    let hot = scroll.dragging() || (in_track && !blocked);
    let t = ui.animate(("scroll_thumb", slot), if hot { 1.0 } else { 0.0 });
    if hot {
        ui.set_cursor(if scroll.dragging() {
            cpui::CursorIcon::Grabbing
        } else {
            cpui::CursorIcon::Grab
        });
    }
    let theme = ui.theme();
    let width = THUMB_W + 2.0 * t;
    // 悬停时给轨道一层淡底：thumb 在哪、还有多长，一眼能看出来。
    if t > 0.01 {
        ui.overlay(Place::At(hit_x0, track_top))
            .w(THUMB_HIT_W)
            .h(track)
            .bg(theme.foreground.alpha(0.06 * t))
            .rounded_full()
            .children(|_| {});
    }
    ui.overlay(Place::At(
        info.view.0 + info.view.2 - 6.0 - (width - THUMB_W),
        track_top + thumb_top,
    ))
    .w(width)
    .h(thumb_h)
    .bg(theme
        .foreground
        .alpha(THUMB_IDLE_ALPHA + (THUMB_HOT_ALPHA - THUMB_IDLE_ALPHA) * t))
    .rounded_full()
    .children(|_| {});
}

/// 悬浮「回到底部 / 回到最新」按钮：消息页和日志页共用同一套尺寸、位置和滑入动画。
///
/// `since` 记录出现时刻（同一个滚动区一个槽位），不需要时调用方置 `None`。
/// 返回 `(按钮矩形, 是否点中)`：矩形给滚动条避让用，避免互相抢点击。
pub(crate) fn float_jump_button(
    ui: &mut Ui<'_>,
    info: &ScrollInfo,
    label: &str,
    since: &mut Option<std::time::Instant>,
    reduced: bool,
) -> (Option<cpui::Rect>, bool) {
    let t = if reduced {
        1.0
    } else {
        appear_t(
            *since.get_or_insert_with(std::time::Instant::now),
            APPEAR_SEC,
        )
    };
    if t < 1.0 {
        ui.request_repaint();
    }
    let bx = info.view.0 + info.view.2 - 150.0;
    let by = info.view.1 + info.view.3 - 64.0 + (1.0 - ease_out(t)) * 8.0;
    let mut rect = None;
    let mut clicked = false;
    ui.overlay(Place::At(bx, by)).children(|ui| {
        let resp = ui.button(label).primary().response();
        rect = Some(resp.rect());
        if resp.clicked() {
            clicked = true;
        }
    });
    (rect, clicked)
}

impl OpenQq {
    /// 悬浮滚动条 + 回到底部 / 回到最新按钮。`to_bottom` 表示最新消息在底部。
    pub(crate) fn scroll_floats(&mut self, ui: &mut Ui<'_>, info: &ScrollInfo, to_bottom: bool) {
        // 回到底部 / 回到最新：出现时从下方 8px 滑入。先画按钮，滚动条要让开它的位置。
        let need_jump = if to_bottom {
            !info.at_bottom
        } else {
            !info.at_top
        };
        let mut clicked = false;
        let mut btn = None;
        if need_jump {
            let label = if to_bottom {
                "回到底部 ↓"
            } else {
                "回到最新 ↑"
            };
            let (rect, hit) = float_jump_button(
                ui,
                info,
                label,
                &mut self.jump_since,
                self.look.reduce_motion,
            );
            btn = rect;
            clicked = hit;
        } else {
            self.jump_since = None;
        }
        if to_bottom {
            scroll_thumb(
                ui,
                &mut self.msg_scroll,
                info,
                scroll::PAD,
                MSG_THUMB_SLOT,
                btn,
            );
        } else {
            // 历史视图（回到最新）的独立槽位，别和日志页的 1 撞。
            scroll_thumb(ui, &mut self.ev_scroll, info, scroll::PAD, 8, btn);
        }
        if clicked {
            self.jump_since = None;
            if to_bottom {
                self.msg_scroll.jump_to_bottom();
            } else {
                self.ev_scroll.jump_to_top();
            }
        }
    }

    pub(crate) fn messages_page(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        // 和设置 / 插件卡片用同一套半透明面色；自己的消息只叠一点主题色，不再用不透明底色。
        let mine_bg = theme.surface.mix(theme.accent, 0.12);
        let auto = self.auto_scroll;
        // 拖文件进窗口 = 直接发图（只认图片，发到当前会话）
        let dropped: Vec<std::path::PathBuf> = ui.dropped_files().to_vec();
        if !dropped.is_empty() {
            for p in dropped {
                let path = p.to_string_lossy().to_string();
                if !looks_like_image(&path) {
                    continue;
                }
                if let Some((mtype, id)) = self.effective_target() {
                    let ok = self.enqueue_segs(mtype, id, &vec![Segment::Image(path.clone())]);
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
        }
        // 只显示当前会话的消息；系统消息（sess=None）始终显示
        let eff = self.effective_target();
        // 本帧要显示的图片先解码进缓存（同一路径只解码一次，之后每帧只取引用）
        let need: Vec<String> = self
            .messages
            .iter()
            .filter(|m| m.sess.is_none() || m.sess == eff)
            .flat_map(|m| m.images.iter().cloned())
            .collect();
        for p in need {
            if !self.img_cache.contains_key(&p) {
                let bmp = load_bitmap(&local_img_path(&p));
                self.img_cache.insert(p, bmp);
            }
        }
        let mut animating = false;
        let has_real = self.messages.iter().any(|m| m.sess.is_some());
        let (_r, info) = self.msg_scroll.show(ui, auto, 10.0, |ui| {
            for m in self.messages.iter().filter(|m| {
                let visible = m.sess.is_none() || m.sess == eff;
                let startup_tip = m.from == "系统" && m.text.starts_with("RustQQ 消息区已就绪");
                visible && !(has_real && startup_tip)
            }) {
                let t = if self.look.reduce_motion {
                    1.0
                } else {
                    appear_t(m.born, APPEAR_SEC)
                };
                if t < 1.0 {
                    animating = true;
                }
                let dy = (1.0 - ease_out(t)) * 6.0;
                let bg = if m.mine { mine_bg } else { theme.surface };
                let border = if m.mine {
                    theme.border.mix(theme.accent, 0.35)
                } else {
                    theme.border
                };
                let mut card = ui.container(
                    card_style(theme)
                        .p(10)
                        .gap(4)
                        .bg(bg)
                        .border(1, border)
                        .offset(0.0, dy)
                        .opacity(0.78 + 0.22 * ease_out(t)),
                );
                if m.mine {
                    card = card.w(420);
                }
                card.children(|ui| {
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text(&m.from).text_sm().font_bold();
                        ui.text(&m.time).text_sm().muted();
                    });
                    ui.text(&m.text);
                    // 图片：最大宽 260，超出等比缩小；读不了画一行占位
                    for p in &m.images {
                        match self.img_cache.get(p).and_then(|o| o.as_ref()) {
                            Some(b) => {
                                let (w, h) = b.size();
                                let s = (260.0_f32 / w as f32).min(1.0);
                                let tw = (w as f32 * s).max(1.0) as i32;
                                let th = (h as f32 * s).max(1.0) as i32;
                                ui.image(b).size(tw, th);
                            }
                            None => {
                                // OneBot 通道给的是 URL，本地缓存的才画得出来
                                let hint = if p.starts_with("http") {
                                    "［图片·远程地址］"
                                } else {
                                    "［图片读取失败］"
                                };
                                ui.text(hint).text_sm().muted();
                            }
                        }
                    }
                });
            }
        });
        if animating {
            ui.request_repaint();
        }
        self.scroll_floats(ui, &info, true);
    }
}
