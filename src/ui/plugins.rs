//! 插件页：四宫格卡片、翻页，以及命令编辑态与作用域的读写。
use crate::*;
use cpui::FileDialog;

impl OpenQq {
    pub(crate) fn plugins_page(&mut self, ui: &mut Ui<'_>) {
        const PAGE_SIZE: usize = 4; // 四宫格：每页 2×2
        let theme = ui.theme();
        let real = self.host.plugins.len();
        // 末尾多留一格「添加插件」入口：位子先占住，点开是说明
        let count = real + 1;
        let total_pages = ((count + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
        if self.plugin_page >= total_pages {
            self.plugin_page = total_pages - 1;
        }
        // 只渲染当前页，翻页时不保留可点击的旧卡片。
        if self.plugin_last != Some(self.plugin_page) {
            if let Some(old) = self.plugin_last {
                self.plugin_dir = if old > self.plugin_page { -1.0 } else { 1.0 };
                self.plugin_anim.replay();
            } else {
                self.plugin_anim.snap(1.0);
            }
            self.plugin_last = Some(self.plugin_page);
        }
        let (pe, more) = self.plugin_anim.step(self.look.reduce_motion);
        if more {
            ui.request_repaint();
        }
        // ---- 插件导入：文件对话框异步，结果下一帧到这里 ----
        let picked: Vec<std::path::PathBuf> = ui
            .file_dialog_result("import-plugin")
            .map(|v| v.to_vec())
            .unwrap_or_default();
        for p in picked {
            let outcome = std::fs::read_to_string(&p)
                .map_err(|e| format!("读文件失败：{e}"))
                .and_then(|text| self.host.install_decl(&text));
            self.status = match outcome {
                Ok(msg) => msg,
                Err(e) => format!("导入失败：{e}"),
            };
        }

        // ---- 动作收集（滚动区外执行，避免借用冲突） ----
        let mut toggle: Option<usize> = None;
        let mut select: Option<usize> = None;
        let mut goto = None;
        let sel_now = self.plugin_sel;

        // 与人格 / 外观页同一套缓动滚动
        let (_, page_info) = self.plugins_scroll.show_with(
            ui,
            ScrollOpts {
                wheel: None,
                keys: false,
                auto: false,
                gap: 12.0,
                pad: 16.0,
                gutter: scroll::GUTTER,
                bg: None,
                align_end: false,
                height: None,
            },
            |ui| {
            let gap = 12.0;
            let stage_h = 170.0 * 2.0 + gap;
            ui.container(Style::column().w_fill().h(stage_h).overflow_hidden())
                .children(|ui| {
                    ui.column()
                        .w_fill()
                        .h(stage_h)
                        .gap(gap)
                        .offset(self.plugin_dir * (1.0 - pe) * 10.0, 0.0)
                        .opacity(0.82 + 0.18 * pe)
                        .children(|ui| {
                            let start = self.plugin_page * PAGE_SIZE;
                            let idx: Vec<usize> =
                                (start..(start + PAGE_SIZE).min(count)).collect();
                            for row in idx.chunks(2) {
                                ui.row().w_fill().gap(gap).children(|ui| {
                                    for &i in row {
                                        if i >= real {
                                            // 「添加插件」入口：选文件导入声明式插件
                                            ui.container(card_style(theme).h(170).p(12).gap(6))
                                                .hover(move |s| {
                                                    s.border(1, theme.border_strong)
                                                        .bg(theme.surface.mix(theme.foreground, 0.04))
                                                })
                                                .active(move |s| s.bg(theme.accent.alpha(0.10)))
                                                .children(|ui| {
                                                    ui.text("＋ 添加插件").font_bold();
                                                    ui.text("选一个插件文件导入（.json）")
                                                        .text_sm()
                                                        .muted()
                                                        .truncate();
                                                    ui.spacer();
                                                    ui.text("声明式插件：命令 / 关键词 + 回复，不用写代码。")
                                                        .text_sm()
                                                        .muted()
                                                        .truncate();
                                                    ui.spacer();
                                                    if ui.button("选择插件文件").clicked() {
                                                        ui.show_file_dialog(
                                                            "import-plugin",
                                                            FileDialog::open_file()
                                                                .title("选择 RustQQ 插件文件")
                                                                .filter("RustQQ 插件", &["json"]),
                                                        );
                                                    }
                                                });
                                            continue;
                                        }
                                        let p = &self.host.plugins[i];
                                        // 只有弹窗真的开着才显示「设置中…」和高亮，关掉就回到普通状态
                                        let selected =
                                            sel_now == Some(i) && self.pwin_open;
                                        // 卡片选中态和别的卡片同一套过渡：底色 / 边框慢慢亮起。
                                        let sel_t = ui.animate(
                                            ("plugin_card", i),
                                            if selected { 1.0 } else { 0.0 },
                                        );
                                        let style = card_style(theme)
                                            .h(170)
                                            .p(12)
                                            .gap(6)
                                            .bg(theme.surface.mix(theme.accent, 0.10 * sel_t))
                                            .border(
                                                1,
                                                theme.border.mix(theme.accent.alpha(0.75), sel_t),
                                            );
                                        let card = ui
                                            .container(style)
                                            .hover(move |s| {
                                                if selected {
                                                    s.bg(theme.accent.alpha(0.10))
                                                        .border(1, theme.accent.alpha(0.9))
                                                } else {
                                                    s.border(1, theme.border_strong)
                                                        .bg(theme.surface.mix(theme.foreground, 0.04))
                                                }
                                            })
                                            .active(move |s| s.bg(theme.accent.alpha(0.12)));
                                        card.children(|ui| {
                                            ui.row().w_fill().gap(8).children(|ui| {
                                                ui.badge(p.mark());
                                                ui.text(p.name()).font_bold();
                                                ui.spacer();
                                                let label = if p.enabled() {
                                                    "启用中"
                                                } else {
                                                    "已停用"
                                                };
                                                let mut b = ui.button(label);
                                                if !p.enabled() {
                                                    b = b.primary();
                                                }
                                                if b.clicked() {
                                                    toggle = Some(i);
                                                }
                                            });
                                            ui.text(p.desc()).text_sm().muted().truncate();
                                            let st = p.status_text();
                                            if !st.is_empty() {
                                                ui.text(st).text_sm().muted().truncate();
                                            }
                                            let cmds = p.commands().len();
                                            ui.text(if cmds > 0 {
                                                format!(
                                                    "{} 个命令 · v{}",
                                                    cmds,
                                                    p.version()
                                                )
                                            } else {
                                                format!("被动生效 · v{}", p.version())
                                            })
                                            .text_sm()
                                            .muted();
                                            ui.spacer();
                                            let mut sb = ui.button(if selected {
                                                "设置中…"
                                            } else {
                                                "设置"
                                            });
                                            if selected {
                                                sb = sb.primary();
                                            }
                                            if sb.clicked() {
                                                select = Some(i);
                                            }
                                        });
                                    }
                                });
                            }
                        });
                });
            // 分页控件
            ui.row().w_fill().gap(6).children(|ui| {
                ui.spacer();
                if ui.button("◀").clicked() {
                    goto = Some(self.plugin_page.saturating_sub(1));
                }
                for pg in 0..total_pages {
                    let mut b = ui.button(format!("{}", pg + 1));
                    if pg == self.plugin_page {
                        b = b.primary();
                    }
                    if b.clicked() {
                        goto = Some(pg);
                    }
                }
                if ui.button("▶").clicked() {
                    goto = Some((self.plugin_page + 1).min(total_pages - 1));
                }
                ui.spacer();
            });
            },
        );
        scroll_thumb(ui, &mut self.plugins_scroll, &page_info, 16.0, 6, None);

        // ---- 动作执行 ----
        if let Some(i) = toggle {
            let on = self.host.plugins[i].enabled();
            self.host.plugins[i].set_enabled(!on);
            // 启用状态要落盘，否则重启又全开
            self.host.mark_dirty();
            self.host.save_if_dirty();
            self.status = format!(
                "{}已{}",
                self.host.plugins[i].name(),
                if on { "停用" } else { "启用" }
            );
        }
        if let Some(i) = select {
            // 卡片上的「设置」：选中并弹出应用内设置弹窗
            self.plugin_sel = Some(i);
            self.load_scope(i);
            self.pwin_open = true;
        }
        if let Some(g) = goto {
            self.plugin_page = g;
        }
    }

    /// 把某个插件已保存的「停用群号」读进表单。
    pub(crate) fn load_scope(&mut self, i: usize) {
        let id = self.host.plugins[i].id().to_string();
        self.scope_text = self
            .host
            .off_groups
            .get(&id)
            .map(|g| {
                g.iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
    }

    /// 把某个插件的命令声明 + 当前覆盖值装进编辑态。
    pub(crate) fn load_cmds(&mut self, i: usize) {
        if self.pwin_cmds_for == Some(i) {
            return;
        }
        let p = &self.host.plugins[i];
        let cfg = p.cfg();
        self.pwin_cmds = p
            .commands()
            .iter()
            .map(|c| {
                let ov = cfg.cmd_ov(c.name);
                CmdEdit {
                    name: c.name,
                    desc: c.desc,
                    aliases: c.aliases,
                    default_cd: c.cooldown,
                    on: ov.on,
                    cd: ov.cd.map(|v| v.to_string()).unwrap_or_default(),
                    alias: cfg.cmd_alias(c.name).to_string(),
                }
            })
            .collect();
        self.pwin_cmds_for = Some(i);
    }

    /// 编辑态写回插件 cfg：
    /// 群视角下，和全局值一样的就不落键（只留差异）；
    /// 全局视角下，和命令声明默认一样的不落键。
    pub(crate) fn push_cmds(&mut self, i: usize) {
        let g = self.pwin_group;
        let edits = self.pwin_cmds.clone();
        let p = &mut self.host.plugins[i];
        let mut base_on: Vec<bool> = Vec::new();
        let mut base_cd: Vec<Option<u64>> = Vec::new();
        let mut base_al: Vec<String> = Vec::new();
        if g != 0 {
            p.cfg().set_group(0);
            for e in &edits {
                let ov = p.cfg().cmd_ov(e.name);
                base_on.push(ov.on);
                base_cd.push(ov.cd);
                base_al.push(p.cfg().cmd_alias(e.name).to_string());
            }
            p.cfg().set_group(g);
        } else {
            for _ in &edits {
                base_on.push(true);
                base_cd.push(None);
                base_al.push(String::new());
            }
        }
        let cfg = p.cfg_mut();
        for (k, e) in edits.iter().enumerate() {
            let on_key = format!("cmd.{}.on", e.name);
            if e.on == base_on[k] {
                cfg.remove(&on_key);
            } else {
                cfg.set(&on_key, serde_json::Value::Bool(e.on));
            }
            let cd =
                e.cd.trim()
                    .parse::<i64>()
                    .ok()
                    .filter(|v| *v >= 0)
                    .map(|v| v as u64);
            let cd_key = format!("cmd.{}.cd", e.name);
            if cd == base_cd[k] {
                cfg.remove(&cd_key);
            } else {
                cfg.set(&cd_key, serde_json::Value::from(cd.unwrap_or(0)));
            }
            let al_key = format!("cmd.{}.alias", e.name);
            let al = split_alias(&e.alias).collect::<Vec<_>>().join(",");
            if al == base_al[k] {
                cfg.remove(&al_key);
            } else {
                cfg.set(&al_key, serde_json::Value::String(al));
            }
        }
    }
}
