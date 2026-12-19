//! 外观页：主题色、明暗、圆角字号、背景图。改一下立刻见效，不用重启。
use crate::look::{BASE_NAMES, DEFAULT_ACCENT, FIT_NAMES, MATERIAL_NAMES, PRESETS};
use crate::*;
use cpui::{Color, FileDialog, Rect};

impl OpenQq {
    pub(crate) fn look_page(&mut self, ui: &mut Ui<'_>) {
        // ---- 选图结果（文件对话框异步，下一帧到这里） ----
        let picked: Vec<std::path::PathBuf> = ui
            .file_dialog_result("look-wall")
            .map(|v| v.to_vec())
            .unwrap_or_default();
        if let Some(p) = picked.first() {
            self.look.bg_image = p.display().to_string();
            self.look_changed();
        }

        // 改动先攒起来，滚动区外统一落盘（闭包里不碰 self 以外的借用）
        let mut changed = false;
        let mut reset = false;
        let mut clear_wall = false;
        let mut open_picker = false;
        let look_now = self.look.clone();
        let wall_err = self.look_error.clone();

        // 和人格页同一套自绘滚动（时间驱动缓动），滚轮手感才一致
        let (_, page_info) = self.look_scroll.show_with(
            ui,
            ScrollOpts {
                wheel: None,
                keys: false,
                auto: false,
                gap: 14.0,
                pad: 16.0,
                gutter: scroll::GUTTER,
                bg: None,
                align_end: false,
                height: None,
            },
            |ui| {
                // ---------------- 主题 ----------------
                ui.card().w_fill().p(16).gap(12).children(|ui| {
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("主题").font_bold();
                        ui.spacer();
                        ui.badge(format!(
                            "{} / 字号 {}",
                            if look_now.dark { "深色" } else { "浅色" },
                            look_now.font.round() as i32
                        ));
                    });

                    // 明暗
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("明暗").text_sm().muted();
                        let mut b = ui.button("浅色");
                        if !look_now.dark {
                            b = b.primary();
                        }
                        if b.clicked() {
                            self.look.dark = false;
                            changed = true;
                        }
                        let mut b = ui.button("深色");
                        if look_now.dark {
                            b = b.primary();
                        }
                        if b.clicked() {
                            self.look.dark = true;
                            changed = true;
                        }
                    });

                    // 主题色：一排色点，选中的描一圈
                    ui.text("主题色").text_sm().muted();
                    ui.row().w_fill().gap(6).children(|ui| {
                        for (_, hex) in PRESETS {
                            let selected = look_now.accent.eq_ignore_ascii_case(hex);
                            let color = look::parse_color(hex);
                            let tint = ui.theme().accent;
                            let resp = ui.canvas(30, 30).paint(move |p| {
                                if selected {
                                    p.circle((15.0, 15.0), 14.0, 2.0, tint);
                                }
                                p.rounded(Rect::new(3.0, 3.0, 24.0, 24.0), 12.0, color);
                            });
                            if resp.clicked() {
                                self.look.accent = hex.to_string();
                                changed = true;
                            }
                        }
                    });
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("自定义").text_sm().muted();
                        if ui
                            .text_input(&mut self.look.accent)
                            .w(120)
                            .placeholder(DEFAULT_ACCENT)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.text("填 #rrggbb，右边实时预览").text_sm().muted();
                        let c = look::parse_color(&self.look.accent);
                        ui.canvas(22, 22).paint(move |p| {
                            p.rounded(Rect::new(2.0, 2.0, 18.0, 18.0), 9.0, c);
                        });
                    });

                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("切换动效").text_sm().muted();
                        for (reduced, name) in [(false, "灵动"), (true, "减少动态效果")] {
                            let mut button = ui.button(name);
                            if look_now.reduce_motion == reduced {
                                button = button.primary();
                            }
                            if button.clicked() {
                                self.look.reduce_motion = reduced;
                                changed = true;
                            }
                        }
                    });

                    // 底色系
                    ui.text("底色系").text_sm().muted();
                    ui.row().w_fill().gap(6).children(|ui| {
                        for (i, name) in BASE_NAMES.iter().enumerate() {
                            let mut b = ui.button(*name);
                            if look_now.base as usize == i {
                                b = b.primary();
                            }
                            if b.clicked() {
                                self.look.base = i as u8;
                                changed = true;
                            }
                        }
                    });

                    // 卡面材质：白纸 / 毛玻璃
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("卡面").text_sm().muted();
                        for (i, name) in MATERIAL_NAMES.iter().enumerate() {
                            let mut b = ui.button(*name);
                            if look_now.material as usize == i {
                                b = b.primary();
                            }
                            if b.clicked() {
                                self.look.material = i as u8;
                                changed = true;
                            }
                        }
                        if look_now.material == 1 && !look_now.has_wall() {
                            ui.text("没有背景图，玻璃后面是空的，和「白纸」一样")
                                .text_sm()
                                .muted();
                        }
                    });

                    // 圆角 / 字号
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.text("圆角").text_sm().muted().w(40);
                        if ui
                            .slider(&mut self.look.radius, 0.0..=16.0)
                            .step(1.0)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.text(format!("{}", self.look.radius.round() as i32))
                            .text_sm()
                            .muted()
                            .w(24);
                    });
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.text("字号").text_sm().muted().w(40);
                        if ui
                            .slider(&mut self.look.font, 12.0..=18.0)
                            .step(1.0)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.text(format!("{}", self.look.font.round() as i32))
                            .text_sm()
                            .muted()
                            .w(24);
                    });
                });

                // ---------------- 背景 ----------------
                ui.card().w_fill().p(16).gap(12).children(|ui| {
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("背景").font_bold();
                        ui.spacer();
                        if self.look.has_wall() {
                            ui.badge("已设置图片");
                        } else {
                            ui.badge("纯色");
                        }
                    });
                    let shown = if self.look.bg_image.is_empty() {
                        "未选择图片".to_string()
                    } else {
                        self.look
                            .bg_image
                            .rsplit(['\\', '/'])
                            .next()
                            .unwrap_or("")
                            .to_string()
                    };
                    ui.text(shown).text_sm().truncate();
                    ui.row().gap(8).children(|ui| {
                        if ui.button("选择图片").primary().clicked() {
                            open_picker = true;
                        }
                        if ui.button("清除背景").clicked() {
                            clear_wall = true;
                        }
                    });

                    ui.text("缩放").text_sm().muted();
                    ui.row().w_fill().gap(6).children(|ui| {
                        for (i, name) in FIT_NAMES.iter().enumerate() {
                            let mut b = ui.button(*name);
                            if look_now.bg_fit as usize == i {
                                b = b.primary();
                            }
                            if b.clicked() {
                                self.look.bg_fit = i as u8;
                                changed = true;
                            }
                        }
                    });

                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.text("模糊").text_sm().muted().w(40);
                        if ui
                            .slider(&mut self.look.bg_blur, 0.0..=40.0)
                            .step(1.0)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.text(format!("{} px", self.look.bg_blur.round() as i32))
                            .text_sm()
                            .muted()
                            .w(48);
                    });
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.text("强度").text_sm().muted().w(40);
                        if ui
                            .slider(&mut self.look.bg_opacity, 0.0..=100.0)
                            .step(1.0)
                            .changed()
                        {
                            changed = true;
                        }
                        ui.text(format!("{}%", self.look.bg_opacity.round() as i32))
                            .text_sm()
                            .muted()
                            .w(48);
                    });
                    ui.text(
                    "强度越高，背景图越清楚、面板越透（文字不会跟着变淡）。模糊调大更像毛玻璃。",
                )
                .text_sm()
                .muted();
                    if !wall_err.is_empty() {
                        ui.text(wall_err.as_str())
                            .text_sm()
                            .text_color(Color::hex(0xdc2626));
                    }
                });

                // ---------------- 重置 ----------------
                ui.row().gap(8).children(|ui| {
                    if ui.button("恢复默认外观").clicked() {
                        reset = true;
                    }
                    ui.text("只重置外观，不动人格 / 连接 / 插件配置。")
                        .text_sm()
                        .muted();
                });
            },
        );
        scroll_thumb(ui, &mut self.look_scroll, &page_info, 16.0, 4, None);

        if open_picker {
            ui.show_file_dialog(
                "look-wall",
                FileDialog::open_file()
                    .title("选择背景图")
                    .filter("图片", &["png", "jpg", "jpeg", "webp", "bmp"]),
            );
        }
        if clear_wall {
            self.look.bg_image.clear();
            self.look_error.clear();
            self.look_changed();
        }
        if reset {
            self.look = look::Look::default();
            self.look_error.clear();
            self.look_changed();
            self.status = "外观已恢复默认".into();
        }
        if changed {
            self.look_changed();
        }
    }
}
