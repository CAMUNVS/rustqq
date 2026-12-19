//! 设置页：OneBot 地址、桥接目录、测试白名单、其他开关。
use crate::*;

impl OpenQq {
    pub(crate) fn settings_page(&mut self, ui: &mut Ui<'_>) {
        // 自动检测在后台线程跑（要起 reg.exe，别卡 UI），结果到这一帧收
        if let Some(rx) = self.qq_detect.take() {
            match rx.try_recv() {
                Ok(Some(dir)) => {
                    self.qq_root = dir.display().to_string();
                    self.status = format!("已找到 QQ：{}", self.qq_root);
                }
                Ok(None) => {
                    self.status =
                        "没找到 QQ 安装目录，请手动填写（一般是 …\\Tencent\\QQNT）".into();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.qq_detect = Some(rx),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        let mut save_whitelist = false;
        let mut login_qzone = false;
        let mut mode_choice: Option<crate::services::Mode> = None;
        let mut endpoint_choice: Option<crate::services::Endpoint> = None;
        let mut open_panel = false;
        let mut open_astrbot = false;
        let mut redetect = false;
        // 先在闭包外算好，避免和 settings_scroll 的可变借用打架
        let current_mode = self.svc.cfg.mode;
        let current_endpoint = self.svc.cfg.endpoint;
        let mode_text = self.mode_line();
        let panel_url = match current_mode {
            crate::services::Mode::External => {
                self.svc.cfg.svc(current_endpoint.kind()).webui.clone()
            }
            // 直连模式的 AstrBot 面板走下面的独立入口，避免两个按钮打开同一个地址。
            crate::services::Mode::Direct | crate::services::Mode::Native => String::new(),
        };
        let astrbot_panel = self.svc.cfg.astrbot.webui.clone();
        let panel_hint = if panel_url.is_empty() && astrbot_panel.is_empty() {
            String::new()
        } else {
            format!(
                "首次登录：AstrBot 账号 astrbot / 密码 {}（仅从 RustQQ 首次启动生效）；SnowLuma 账号 admin / 密码 {}。登录后请改密。",
                crate::services::ASTRBOT_INITIAL_PASSWORD,
                crate::runtime::SNOWLUMA_PASSWORD
            )
        };
        // 设置是高密度表单：整页先铺一块不透明底（和日志面板同一套做法），
        // 壁纸只留在侧栏和卡片之间的缝里。底色必须由外层容器画：
        // 只给 ScrollOpts.bg 的话滚动区仍会透出壁纸。
        let theme_now = ui.theme();
        ui.container(
            Style::column()
                .w_fill()
                .fill()
                .bg(look::content_surface(&theme_now))
                .border(1, theme_now.border)
                .rounded(theme_now.radius_lg),
        )
        .p(0)
        .children(|ui| {
        // 与人格 / 外观页同一套缓动滚动
        let (_, page_info) = self.settings_scroll.show_with(
            ui,
            ScrollOpts {
                wheel: None,
                keys: false,
                auto: false,
                gap: 14.0,
                pad: 16.0,
                gutter: scroll::GUTTER,
                align_end: false,
                height: None,
                ..ScrollOpts::default()
            },
            |ui| {
            ui.heading("运行模式");
            ui.text("只选一种。路径、参数和启动命令会自动检测，结果写入「日志」页。")
                .text_sm()
                .muted();
            let theme = ui.theme();
            let current = current_mode;
            ui.grid_cols(3).w_fill().gap(10).items_stretch().children(|ui| {
                for m in [
                    crate::services::Mode::Native,
                    crate::services::Mode::External,
                    crate::services::Mode::Direct,
                ] {
                    let selected = current == m;
                    // 选中边框 / 底色的过渡，点卡片时不会硬切。
                    let sel_t = ui.animate(("mode_card", m.name()), if selected { 1.0 } else { 0.0 });
                    let mut card = ui
                        .card()
                        .w_fill()
                        .p(10)
                        .gap(4)
                        .bg(theme.surface.mix(theme.accent, 0.05 * sel_t))
                        .border(1, theme.border.mix(theme.accent.alpha(0.85), sel_t));
                    if selected {
                        card = card.hover(move |s| s.border(1, theme.accent.alpha(0.95)));
                    } else {
                        card = card.hover(move |s| {
                            s.border(1, theme.border_strong)
                                .bg(theme.surface.mix(theme.foreground, 0.04))
                        });
                    }
                    card = card.active(move |s| s.bg(theme.accent.alpha(0.10)));
                    let (_, resp) = card.children_with_response(|ui| {
                        ui.row().w_fill().children(|ui| {
                            ui.text(m.name()).font_bold();
                            ui.spacer();
                            if selected {
                                ui.badge("当前").icon(IconName::Circle);
                            }
                        });
                        ui.text(m.desc()).text_sm().muted();
                        // 外置模式只多一个协议端小切换：NapCat / SnowLuma，两个都随包内置。
                        if m == crate::services::Mode::External && current == m {
                            ui.row().gap(4).children(|ui| {
                                for ep in [
                                    crate::services::Endpoint::NapCat,
                                    crate::services::Endpoint::SnowLuma,
                                ] {
                                    let active = current_endpoint == ep;
                                    let r = if active {
                                        ui.button(ep.name()).small().primary()
                                    } else {
                                        ui.button(ep.name()).small().ghost()
                                    };
                                    if r.clicked() && !active {
                                        endpoint_choice = Some(ep);
                                    }
                                }
                            });
                        }
                    });
                    // 整张卡片就是入口：点一下切换；已是当前模式时不重复应用。
                    if resp.hovered() {
                        ui.set_cursor(cpui::CursorIcon::Pointer);
                    }
                    if resp.clicked() && !selected {
                        mode_choice = Some(m);
                    }
                }
            });
            ui.text(mode_text.as_str()).text_sm();

            ui.row().w_fill().gap(8).children(|ui| {
                ui.text("服务控制").text_sm().muted();
                ui.text("启动 / 连接 / 报错统一看「日志」页").text_sm().muted();
                ui.spacer();
                if !panel_url.is_empty()
                    && ui
                        .button("协议端面板")
                        .small()
                        .ghost()
                        .clicked()
                {
                    open_panel = true;
                }
                if !astrbot_panel.is_empty()
                    && ui
                        .button("AstrBot 面板")
                        .small()
                        .ghost()
                        .tooltip("AstrBot 的 WebUI；需先启动 AstrBot")
                        .clicked()
                {
                    open_astrbot = true;
                }
                if ui.button("重新检测").small().ghost().clicked() {
                    redetect = true;
                }
            });
            if !panel_hint.is_empty() {
                ui.text(panel_hint.as_str()).text_sm().muted();
            }
            ui.text("连接参数、默认账号和常见地址见侧栏「关于」。")
                .text_sm()
                .muted();
            ui.separator();
            ui.heading("OneBot 连接");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("正向 WebSocket 地址").text_sm().muted();
                ui.text_input(&mut self.ws_url).placeholder("ws://127.0.0.1:8080");
            });
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("access_token（留空则不鉴权）").text_sm().muted();
                ui.text_input(&mut self.ws_token).placeholder("可选");
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("连接").primary().clicked() {
                    let (rx, tx) = ws::start(self.ws_url.clone(), self.ws_token.clone(), ui.waker());
                    self.rx = Some(rx);
                    self.ws_connected = false;
                    self.tx.attach_ws(tx);
                }
                if ui.button("断开").clicked() {
                    self.ws_connected = false;
                    self.tx.shutdown_ws();
                    self.rx = None;
                    self.status = "未连接".into();
                }
            });
            ui.separator();
            ui.heading("QQ 桥接（直接挂接 QQ NT）");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("QQ 安装目录").text_sm().muted();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text_input(&mut self.qq_root)
                        .w_fill()
                        .placeholder(r"C:\Program Files\Tencent\QQNT");
                    let detecting = self.qq_detect.is_some();
                    if ui
                        .button(if detecting { "查找中…" } else { "自动检测" })
                        .clicked()
                        && !detecting
                    {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let waker = ui.waker();
                        std::thread::spawn(move || {
                            let found = util::detect_qq_root();
                            let _ = tx.send(found);
                            waker.wake();
                        });
                        self.qq_detect = Some(rx);
                        self.status = "正在查找 QQ 安装目录…".into();
                    }
                });
            });
            ui.text("QQ 已在运行时也能接管：首次会自动重启 QQ 安装常驻 hook，之后 RustQQ 重启会自动重连。默认不自动拉起 QQ，需要时点「挂接 QQ」或勾选下面的选项。").text_sm().muted();
            ui.checkbox(&mut self.qq_auto_attach, "启动时自动接管 QQ（可能拉起 / 重启 QQ）");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("固定接管 QQ 号（留空 = 不限制；多账号时只处理这个号）").text_sm().muted();
                ui.text_input(&mut self.qq_account)
                    .w_fill()
                    .placeholder("例如 123456789");
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("挂接 QQ").primary().clicked() {
                    if self.tx.bridge_up() {
                        // 旧桥接还在等 hook 连接时再次启动会抢同一个命名管道；
                        // 让用户先显式停止，避免并发 run_hot。
                        self.status =
                            "QQ 桥接已在运行；如需重新挂接，先点「停止桥接」".into();
                    } else {
                        // 注入器资源按运行期路径找（exe 旁 native/ 等），不烧编译期源码路径
                        match util::native_paths() {
                            Ok((launch, bootstrap, payload)) => {
                                let account = self.qq_account.trim().parse::<i64>().ok();
                                let (rx, tx) = transport::qqbridge::start(
                                    self.qq_root.clone(),
                                    launch,
                                    bootstrap,
                                    payload,
                                    account,
                                    self.qq_auto_attach,
                                    ui.waker(),
                                );
                                self.bridge_rx = Some(rx);
                                self.tx.attach_bridge(tx);
                            }
                            Err(e) => self.status = e,
                        }
                    }
                }
                if ui.button("停止桥接").clicked() {
                    self.tx.shutdown_bridge();
                    self.bridge_rx = None;
                    self.status = "未连接".into();
                }
            });
            ui.separator();
            ui.heading("测试发送白名单");
            ui.checkbox(&mut self.test_only, "只往白名单里的 QQ / 群发消息（测试模式）");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("允许的 QQ 号（逗号分隔）").text_sm().muted();
                ui.text_input(&mut self.test_uids_text)
                    .w_fill()
                    .placeholder("例如 111111111,222222222");
                ui.text("允许的群号（逗号分隔）").text_sm().muted();
                ui.text_input(&mut self.test_groups_text)
                    .w_fill()
                    .placeholder("例如 999999999");
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("保存白名单").clicked() {
                    save_whitelist = true;
                }
            });
            ui.text(
                "开启后：其他会话的回复、禁言 / 撤回等动作、定时说说都不会发出，只在日志记一条拦截。",
            )
            .text_sm()
            .muted();
            ui.separator();
            ui.heading("QQ 空间登录态");
            let state = match std::fs::metadata(util::qzone_cookie_path()) {
                Ok(m) => {
                    let mins = m
                        .modified()
                        .ok()
                        .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
                        .map(|d| d.as_secs() / 60)
                        .unwrap_or(0);
                    if mins < 2 {
                        "已登录（刚刚保存）".to_string()
                    } else if mins < 120 {
                        format!("已登录（{mins} 分钟前保存）")
                    } else {
                        format!("已登录（{} 小时前保存）", mins / 60)
                    }
                }
                Err(_) => "未登录".to_string(),
            };
            ui.text(state.as_str()).text_sm();
            ui.row().gap(8).children(|ui| {
                if ui.button("扫码登录空间").primary().clicked() {
                    login_qzone = true;
                }
                if ui.button("清除登录态").clicked() {
                    let _ = std::fs::remove_file(util::qzone_cookie_path());
                    self.status = "已清除 QQ 空间登录态".into();
                }
            });
            ui.text(
                "扫码窗口用手机 QQ 登录 qzone.qq.com，成功后自动保存 cookie（含 HttpOnly 的 p_skey）。空间说说要靠这份登录态才发得出去。",
            )
            .text_sm()
            .muted();
            ui.separator();
            ui.heading("其他");
            ui.checkbox(&mut self.auto_scroll, "消息自动滚动到底部（吸底跟随）");
            ui.checkbox(&mut self.verbose, "记录原始收发报文（调试用）");
            ui.text("滚轮或触控板上下滚动；内容超出时右侧会出现一条指示。")
                .text_sm()
                .muted();
            },
        );
        scroll_thumb(ui, &mut self.settings_scroll, &page_info, 16.0, 5, None);
        });
        if let Some(m) = mode_choice {
            self.apply_mode(m);
        }
        if let Some(ep) = endpoint_choice {
            if ep != self.svc.cfg.endpoint {
                self.svc.cfg.endpoint = ep;
                self.svc.note(format!("外置协议端 → {}", ep.name()));
                self.apply_mode(crate::services::Mode::External);
            }
        }
        if open_panel {
            // 面板地址由自动检测写好：NapCat 带 token，SnowLuma 是 WebUI 入口。
            crate::util::open_url(&panel_url);
        }
        if open_astrbot {
            crate::util::open_url(&astrbot_panel);
        }
        if redetect {
            self.autodetect_services();
            self.status = "已重新检测服务；结果见「日志」页".into();
        }
        if login_qzone {
            self.start_qzone_login();
        }
        if save_whitelist {
            self.status = match save_settings(self) {
                Ok(()) => "白名单已保存".into(),
                Err(e) => e,
            };
        }
    }
}
