//! Modern GPU-accelerated native UI (`eframe`/`egui`) — 0% WebView2 required.
//!
//! Mirrors the WebView design (dark & light themes, sidebar with ID/PIN/permissions/autostart,
//! saved devices grid, incoming approval dialog, and full Settings modal) so PCs without
//! Microsoft Edge WebView2 Runtime get a first-class modern desktop experience.

#[cfg(target_os = "windows")]
pub fn run_native_fallback(cfg: crate::AppConfig, start_in_background: bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use eframe::egui::{self, Color32, CornerRadius, FontId, Frame, Margin, RichText, Stroke, Vec2};
    use remoteconnect_agent::viewer::{
        start_native_viewer, NativeViewerConfig, NativeViewerHandle,
    };
    use remoteconnect_agent::{start_agent, AgentConfig, AgentEvent, AgentHandle};
    use remoteconnect_protocol::{generate_pin, normalize_device_id, MouseBtn, SessionPermissions};
    use tokio::sync::mpsc;

    use crate::{
        autostart, check_latest_release_sync, default_recordings_dir, install_windows_update_sync,
        shortcut, AppConfig, LatestReleaseInfo, SavedDevice, UserPreferences,
    };

    #[derive(Clone)]
    struct ActiveSession {
        session_id: String,
        viewer_name: String,
    }

    #[derive(Clone)]
    struct PendingRequest {
        session_id: String,
        viewer_name: String,
        perms: SessionPermissions,
    }

    struct SharedAgentState {
        status: String,
        sessions: Vec<ActiveSession>,
        pending: Option<PendingRequest>,
        toast: Option<(String, Instant)>,
        voice_active: bool,
        voice_muted: bool,
        chat_messages: Vec<(String, String, bool)>,
    }

    fn format_id(id: &str) -> String {
        let digits: String = id.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 9 {
            format!("{} {} {}", &digits[0..3], &digits[3..6], &digits[6..9])
        } else {
            id.to_string()
        }
    }

    fn parse_hex_color_opt(hex: &str) -> Option<[u8; 3]> {
        let s = hex.trim().trim_start_matches('#');
        if s.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&s[0..2], 16),
                u8::from_str_radix(&s[2..4], 16),
                u8::from_str_radix(&s[4..6], 16),
            ) {
                return Some([r, g, b]);
            }
        }
        None
    }

    fn parse_hex_color(hex: &str) -> [u8; 3] {
        parse_hex_color_opt(hex).unwrap_or([0x2D, 0x39, 0x8F]) // Azul marino predeterminado del logo
    }

    fn contrast_text_for(rgb: [u8; 3]) -> Color32 {
        let lum = (0.299 * (rgb[0] as f32) + 0.587 * (rgb[1] as f32) + 0.114 * (rgb[2] as f32))
            / 255.0;
        if lum > 0.62 {
            Color32::from_rgb(15, 23, 42)
        } else {
            Color32::WHITE
        }
    }

    fn readable_accent(rgb: [u8; 3], dark_mode: bool) -> Color32 {
        let lum = (0.299 * (rgb[0] as f32) + 0.587 * (rgb[1] as f32) + 0.114 * (rgb[2] as f32))
            / 255.0;
        if dark_mode && lum < 0.36 {
            Color32::from_rgb(
                ((rgb[0] as f32) + (255.0 - rgb[0] as f32) * 0.42).round() as u8,
                ((rgb[1] as f32) + (255.0 - rgb[1] as f32) * 0.42).round() as u8,
                ((rgb[2] as f32) + (255.0 - rgb[2] as f32) * 0.42).round() as u8,
            )
        } else if !dark_mode && lum > 0.68 {
            Color32::from_rgb(
                ((rgb[0] as f32) * 0.68).round() as u8,
                ((rgb[1] as f32) * 0.68).round() as u8,
                ((rgb[2] as f32) * 0.68).round() as u8,
            )
        } else {
            Color32::from_rgb(rgb[0], rgb[1], rgb[2])
        }
    }

    #[allow(dead_code)]
    fn server_ws_to_http(ws_url: &str) -> String {
        let s = ws_url
            .replacen("wss://", "https://", 1)
            .replacen("ws://", "http://", 1);
        s.strip_suffix("/ws").unwrap_or(&s).to_string()
    }

    #[derive(PartialEq, Eq, Clone, Copy)]
    enum SettingsTab {
        General,
        Media,
        Server,
    }

    struct ActiveNativeViewer {
        target_id: String,
        handle: NativeViewerHandle,
        texture: Option<egui::TextureHandle>,
        last_frame_seq: u64,
        fps: u8,
        bitrate_kbps: u32,
        selected_display: usize,
        scale: f32,
        audio_muted: bool,
        show_chat: bool,
        chat_input: String,
        retry_pin: String,
        remember_retry_pin: bool,
        last_mouse_sent: Instant,
        last_mouse_pos: (f64, f64),
        pending_mouse_pos: Option<(f64, f64)>,
        mouse_down: [bool; 3],
        is_fullscreen: bool,
        phone_window_mode: bool,
        mod_ctrl: bool,
        mod_shift: bool,
        mod_alt: bool,
    }

    fn egui_key_to_code(key: egui::Key) -> Option<(&'static str, &'static str)> {
        use egui::Key as K;
        Some(match key {
            K::A => ("KeyA", "a"), K::B => ("KeyB", "b"), K::C => ("KeyC", "c"),
            K::D => ("KeyD", "d"), K::E => ("KeyE", "e"), K::F => ("KeyF", "f"),
            K::G => ("KeyG", "g"), K::H => ("KeyH", "h"), K::I => ("KeyI", "i"),
            K::J => ("KeyJ", "j"), K::K => ("KeyK", "k"), K::L => ("KeyL", "l"),
            K::M => ("KeyM", "m"), K::N => ("KeyN", "n"), K::O => ("KeyO", "o"),
            K::P => ("KeyP", "p"), K::Q => ("KeyQ", "q"), K::R => ("KeyR", "r"),
            K::S => ("KeyS", "s"), K::T => ("KeyT", "t"), K::U => ("KeyU", "u"),
            K::V => ("KeyV", "v"), K::W => ("KeyW", "w"), K::X => ("KeyX", "x"),
            K::Y => ("KeyY", "y"), K::Z => ("KeyZ", "z"),
            K::Num0 => ("Digit0", "0"), K::Num1 => ("Digit1", "1"), K::Num2 => ("Digit2", "2"),
            K::Num3 => ("Digit3", "3"), K::Num4 => ("Digit4", "4"), K::Num5 => ("Digit5", "5"),
            K::Num6 => ("Digit6", "6"), K::Num7 => ("Digit7", "7"), K::Num8 => ("Digit8", "8"),
            K::Num9 => ("Digit9", "9"),
            K::Enter => ("Enter", "Enter"),
            K::Backspace => ("Backspace", "Backspace"),
            K::Tab => ("Tab", "Tab"),
            K::Escape => ("Escape", "Escape"),
            K::Space => ("Space", " "),
            K::Delete => ("Delete", "Delete"),
            K::Insert => ("Insert", "Insert"),
            K::Home => ("Home", "Home"),
            K::End => ("End", "End"),
            K::PageUp => ("PageUp", "PageUp"),
            K::PageDown => ("PageDown", "PageDown"),
            K::ArrowUp => ("ArrowUp", "ArrowUp"),
            K::ArrowDown => ("ArrowDown", "ArrowDown"),
            K::ArrowLeft => ("ArrowLeft", "ArrowLeft"),
            K::ArrowRight => ("ArrowRight", "ArrowRight"),
            K::F1 => ("F1", "F1"), K::F2 => ("F2", "F2"), K::F3 => ("F3", "F3"),
            K::F4 => ("F4", "F4"), K::F5 => ("F5", "F5"), K::F6 => ("F6", "F6"),
            K::F7 => ("F7", "F7"), K::F8 => ("F8", "F8"), K::F9 => ("F9", "F9"),
            K::F10 => ("F10", "F10"), K::F11 => ("F11", "F11"), K::F12 => ("F12", "F12"),
            _ => return None,
        })
    }

    struct NativeRemoteApp {
        cfg: AppConfig,
        dark_mode: bool,
        autostart_enabled: bool,
        show_pin: bool,
        target_id_input: String,
        target_pin_input: String,
        remember_password: bool,
        device_query: String,

        // Agent bridge
        agent: Option<AgentHandle>,
        shared: Arc<Mutex<SharedAgentState>>,
        rt: Arc<tokio::runtime::Runtime>,

        // Modals
        show_settings: bool,
        settings_tab: SettingsTab,
        prefs_draft: UserPreferences,
        server_url_draft: String,
        device_name_draft: String,
        auth_token_draft: String,

        show_access_modal: bool,
        pin_draft: String,
        pin_enabled_draft: bool,
        custom_pw_draft: String,
        custom_pw_enabled_draft: bool,
        perms_draft: SessionPermissions,

        show_add_device: bool,
        new_dev_name: String,
        new_dev_id: String,
        new_dev_pin: String,

        show_chat: bool,
        chat_input: String,
        active_viewer: Option<ActiveNativeViewer>,

        // Updater & Compact Floating Widget Mode
        update_info: Arc<Mutex<Option<LatestReleaseInfo>>>,
        checking_update: Arc<AtomicBool>,
        updating_app: Arc<AtomicBool>,
        update_exit_requested: Arc<AtomicBool>,
        widget_mode: bool,
        widget_auto_shown_for: Option<String>,
    }

    impl NativeRemoteApp {
        fn new(cfg: AppConfig) -> Self {
            let rt = Arc::new(tokio::runtime::Runtime::new().expect("tokio runtime"));
            let shared = Arc::new(Mutex::new(SharedAgentState {
                status: "connecting".into(),
                sessions: vec![],
                pending: None,
                toast: None,
                voice_active: false,
                voice_muted: false,
                chat_messages: vec![],
            }));

            let mut app = Self {
                prefs_draft: cfg.preferences.clone(),
                server_url_draft: cfg.server_url.clone(),
                device_name_draft: cfg.device_name.clone(),
                auth_token_draft: cfg.auth_token.clone().unwrap_or_default(),
                pin_draft: cfg.pin.clone(),
                pin_enabled_draft: cfg.pin_enabled,
                custom_pw_draft: cfg.custom_password.clone().unwrap_or_default(),
                custom_pw_enabled_draft: cfg.custom_password_enabled,
                perms_draft: cfg.default_permissions,
                cfg,
                dark_mode: true,
                autostart_enabled: autostart::is_enabled(),
                show_pin: true,
                target_id_input: String::new(),
                target_pin_input: String::new(),
                remember_password: true,
                device_query: String::new(),
                agent: None,
                shared,
                rt,
                show_settings: false,
                settings_tab: SettingsTab::General,
                show_access_modal: false,
                show_add_device: false,
                new_dev_name: String::new(),
                new_dev_id: String::new(),
                new_dev_pin: String::new(),
                show_chat: false,
                chat_input: String::new(),
                active_viewer: None,
                update_info: Arc::new(Mutex::new(None)),
                checking_update: Arc::new(AtomicBool::new(false)),
                updating_app: Arc::new(AtomicBool::new(false)),
                update_exit_requested: Arc::new(AtomicBool::new(false)),
                widget_mode: false,
                widget_auto_shown_for: None,
            };
            app.restart_agent();
            app.check_updates(false);
            app
        }

        fn check_updates(&self, manual: bool) {
            if self
                .checking_update
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }
            let info_slot = self.update_info.clone();
            let checking = self.checking_update.clone();
            let shared = self.shared.clone();
            std::thread::spawn(move || {
                let res = check_latest_release_sync();
                match res {
                    Ok(info) => {
                        let has = info.has_update;
                        let tag = info.latest_tag.clone();
                        if let Ok(mut guard) = info_slot.lock() {
                            *guard = Some(info);
                        }
                        if manual {
                            if let Ok(mut st) = shared.lock() {
                                st.toast = Some((
                                    if has {
                                        format!("Nueva versión disponible: {}", tag)
                                    } else {
                                        format!("Ya tienes la última versión (v{})", env!("CARGO_PKG_VERSION"))
                                    },
                                    Instant::now() + Duration::from_secs(4),
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        if manual {
                            if let Ok(mut st) = shared.lock() {
                                st.toast = Some((
                                    format!("Error buscando actualizaciones: {}", e),
                                    Instant::now() + Duration::from_secs(4),
                                ));
                            }
                        }
                    }
                }
                checking.store(false, Ordering::SeqCst);
            });
        }

        fn trigger_update(&mut self, url: String) {
            if self
                .updating_app
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }
            self.notify("Descargando actualización...");
            if let Some(v) = self.active_viewer.take() {
                v.handle.disconnect();
            }
            if let Some(a) = self.agent.take() {
                a.stop();
            }
            let updating = self.updating_app.clone();
            let exit_flag = self.update_exit_requested.clone();
            let shared = self.shared.clone();
            std::thread::spawn(move || match install_windows_update_sync(url) {
                Ok(()) => {
                    exit_flag.store(true, Ordering::SeqCst);
                }
                Err(e) => {
                    updating.store(false, Ordering::SeqCst);
                    if let Ok(mut st) = shared.lock() {
                        st.toast = Some((
                            format!("Error al actualizar: {}", e),
                            Instant::now() + Duration::from_secs(5),
                        ));
                    }
                }
            });
        }

        fn enter_widget_mode(&mut self) {
            self.widget_mode = true;
        }

        fn exit_widget_mode(&mut self) {
            self.widget_mode = false;
        }

        fn notify(&self, msg: impl Into<String>) {
            let dur = Duration::from_millis(self.cfg.preferences.toast_duration_ms.clamp(1500, 15_000) as u64);
            if let Ok(mut st) = self.shared.lock() {
                st.toast = Some((msg.into(), Instant::now() + dur));
            }
        }

        fn restart_agent(&mut self) {
            if let Some(old) = self.agent.take() {
                old.stop();
            }
            let agent_cfg = AgentConfig {
                server_url: self.cfg.server_url.clone(),
                device_id: self.cfg.device_id.clone(),
                device_name: self.cfg.device_name.clone(),
                pin: self.cfg.pin.clone(),
                pin_enabled: self.cfg.pin_enabled,
                custom_password: self.cfg.custom_password.clone(),
                custom_password_enabled: self.cfg.custom_password_enabled,
                default_permissions: self.cfg.default_permissions,
                auto_accept: false,
                auth_token: self.cfg.auth_token.clone(),
                custom_turn_urls: Some(self.cfg.preferences.turn_urls.clone())
                    .filter(|s| !s.trim().is_empty()),
                custom_turn_username: Some(self.cfg.preferences.turn_username.clone())
                    .filter(|s| !s.trim().is_empty()),
                custom_turn_credential: Some(self.cfg.preferences.turn_credential.clone())
                    .filter(|s| !s.trim().is_empty()),
                force_turn_relay: self.cfg.preferences.force_turn_relay,
            };

            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
            let handle = self.rt.block_on(async move { start_agent(agent_cfg, ev_tx) });
            self.agent = Some(handle);

            let shared = self.shared.clone();
            let default_perms = self.cfg.default_permissions;
            self.rt.spawn(async move {
                while let Some(ev) = ev_rx.recv().await {
                    let Ok(mut st) = shared.lock() else { continue };
                    match ev {
                        AgentEvent::Connecting { .. } => st.status = "connecting".into(),
                        AgentEvent::Registered { .. } => st.status = "online".into(),
                        AgentEvent::Disconnected { .. } => st.status = "offline".into(),
                        AgentEvent::IncomingRequest {
                            session_id,
                            viewer_name,
                        } => {
                            st.pending = Some(PendingRequest {
                                session_id,
                                viewer_name,
                                perms: default_perms,
                            });
                        }
                        AgentEvent::SessionStarted {
                            session_id,
                            viewer_name,
                        } => {
                            st.sessions.retain(|s| s.session_id != session_id);
                            st.sessions.push(ActiveSession {
                                session_id,
                                viewer_name: viewer_name.clone(),
                            });
                            st.toast = Some((
                                format!("Sesión iniciada por {}", viewer_name),
                                Instant::now() + Duration::from_secs(4),
                            ));
                        }
                        AgentEvent::SessionEnded { session_id, .. } => {
                            let ended_name = st
                                .sessions
                                .iter()
                                .find(|s| s.session_id == session_id)
                                .map(|s| s.viewer_name.clone());
                            st.sessions.retain(|s| s.session_id != session_id);
                            if let Some(name) = ended_name {
                                st.toast = Some((
                                    format!("Desconectado: {} finalizó la sesión", name),
                                    Instant::now() + Duration::from_secs(4),
                                ));
                            }
                            if st.sessions.is_empty() {
                                st.voice_active = false;
                                st.voice_muted = false;
                            }
                        }
                        AgentEvent::VoiceCallState { state, muted, .. } => {
                            st.voice_active = state == "active";
                            st.voice_muted = muted;
                        }
                        AgentEvent::ChatMessage { sender, text, .. } => {
                            st.chat_messages.push((sender, text, false));
                            if st.chat_messages.len() > 80 {
                                let drain_n = st.chat_messages.len() - 80;
                                st.chat_messages.drain(..drain_n);
                            }
                        }
                        AgentEvent::Error { message } => {
                            st.toast = Some((
                                format!("Error: {}", message),
                                Instant::now() + Duration::from_secs(4),
                            ));
                        }
                    }
                }
            });
        }

        fn open_native_viewer(
            &mut self,
            ctx: &egui::Context,
            device_id: &str,
            pin: Option<String>,
        ) {
            let clean = normalize_device_id(device_id);
            if clean.is_empty() {
                self.notify("Ingresa un ID de dispositivo válido");
                return;
            }
            if let Some(prev) = self.active_viewer.take() {
                prev.handle.disconnect();
            }
            let resolved_pin = pin.filter(|s| !s.trim().is_empty()).or_else(|| {
                self.cfg
                    .saved_devices
                    .iter()
                    .find(|d| d.id == clean)
                    .and_then(|d| d.pin.clone())
            });
            let ctx_c = ctx.clone();
            let handle = start_native_viewer(
                &self.rt,
                NativeViewerConfig {
                    server_url: self.cfg.server_url.clone(),
                    target_device_id: clean.clone(),
                    viewer_name: self.cfg.device_name.clone(),
                    pin: resolved_pin.clone(),
                    auth_token: self.cfg.auth_token.clone(),
                    initial_fps: self.cfg.preferences.default_fps.max(30),
                    initial_bitrate_kbps: self.cfg.preferences.default_bitrate_kbps.max(4000),
                    initial_scale: self.cfg.preferences.default_scale,
                    mute_audio_on_connect: self.cfg.preferences.mute_audio_on_connect,
                    custom_turn_urls: Some(self.cfg.preferences.turn_urls.clone())
                        .filter(|s| !s.trim().is_empty()),
                    custom_turn_username: Some(self.cfg.preferences.turn_username.clone())
                        .filter(|s| !s.trim().is_empty()),
                    custom_turn_credential: Some(self.cfg.preferences.turn_credential.clone())
                        .filter(|s| !s.trim().is_empty()),
                    force_turn_relay: self.cfg.preferences.force_turn_relay,
                },
                move || ctx_c.request_repaint(),
            );
            self.active_viewer = Some(ActiveNativeViewer {
                target_id: clean,
                handle,
                texture: None,
                last_frame_seq: 0,
                fps: self.cfg.preferences.default_fps.max(30),
                bitrate_kbps: self.cfg.preferences.default_bitrate_kbps.max(4000),
                selected_display: 0,
                scale: self.cfg.preferences.default_scale,
                audio_muted: self.cfg.preferences.mute_audio_on_connect,
                show_chat: false,
                chat_input: String::new(),
                retry_pin: resolved_pin.unwrap_or_default(),
                remember_retry_pin: true,
                last_mouse_sent: Instant::now(),
                last_mouse_pos: (-1.0, -1.0),
                pending_mouse_pos: None,
                mouse_down: [false; 3],
                is_fullscreen: false,
                phone_window_mode: false,
                mod_ctrl: false,
                mod_shift: false,
                mod_alt: false,
            });
        }

        fn render_native_viewer(&mut self, ctx: &egui::Context) {
            let mut close_viewer = false;
            let mut retry_req: Option<(String, Option<String>, bool)> = None;

            let Some(v) = self.active_viewer.as_mut() else {
                return;
            };

            let (
                status,
                status_detail,
                host_name,
                displays,
                permissions,
                p2p_ok,
                live_fps,
                live_kbps,
                rtt_ms,
                voice_active,
                voice_muted,
                chat_msgs,
                new_frame,
            ) = {
                let mut st = v.handle.state.lock().unwrap();
                let frame = if st.latest_frame.as_ref().map(|f| f.seq).unwrap_or(0) > v.last_frame_seq {
                    st.latest_frame.take()
                } else {
                    None
                };
                (
                    st.status.clone(),
                    st.status_detail.clone(),
                    st.host_name.clone(),
                    st.displays.clone(),
                    st.permissions,
                    st.p2p_connected,
                    st.live_fps,
                    st.live_kbps,
                    st.rtt_ms,
                    st.voice_active,
                    st.voice_muted,
                    st.chat_messages.clone(),
                    frame,
                )
            };

            if let Some(frame) = new_frame {
                v.last_frame_seq = frame.seq;
                let color_img = egui::ColorImage::from_rgba_unmultiplied(
                    [frame.width, frame.height],
                    &frame.rgba,
                );
                match &mut v.texture {
                    Some(tex) => tex.set(color_img, egui::TextureOptions::LINEAR),
                    None => {
                        v.texture = Some(ctx.load_texture(
                            "rc-native-remote-frame",
                            color_img,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
            }

            let danger = Color32::from_rgb(239, 68, 68);
            let success = Color32::from_rgb(34, 197, 94);
            let muted = if self.dark_mode {
                Color32::from_rgb(148, 163, 184)
            } else {
                Color32::from_rgb(100, 116, 139)
            };

            if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
                v.is_fullscreen = !v.is_fullscreen;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(v.is_fullscreen));
            }

            if !v.is_fullscreen && !v.phone_window_mode {
                egui::TopBottomPanel::top("native_viewer_toolbar")
                    .exact_height(46.0)
                    .show(ctx, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.label(RichText::new(&host_name).strong().size(14.0));
                            ui.label(
                                RichText::new(if p2p_ok { "⚡ P2P Directo" } else { "Conectando P2P..." })
                                    .size(11.5)
                                    .color(if p2p_ok { success } else { muted }),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} FPS  {} kbps{}",
                                    live_fps,
                                    live_kbps,
                                    rtt_ms.map(|r| format!("  {} ms", r)).unwrap_or_default()
                                ))
                                .font(FontId::monospace(11.0))
                                .color(muted),
                            );

                            if displays.len() > 1 {
                                egui::ComboBox::from_id_salt("native_disp_sel")
                                    .selected_text(format!("Pantalla {}", v.selected_display + 1))
                                    .show_ui(ui, |ui| {
                                        for (idx, d) in displays.iter().enumerate() {
                                            if ui
                                                .selectable_value(
                                                    &mut v.selected_display,
                                                    idx,
                                                    format!("Pantalla {} ({}x{})", idx + 1, d.width, d.height),
                                                )
                                                .clicked()
                                            {
                                                v.handle.send_stream_config(
                                                    v.fps,
                                                    v.bitrate_kbps,
                                                    idx,
                                                    v.scale,
                                                    false,
                                                );
                                            }
                                        }
                                    });
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("X Desconectar").color(Color32::WHITE),
                                        )
                                        .fill(danger),
                                    )
                                    .clicked()
                                {
                                    close_viewer = true;
                                }

                                if let Some(tex) = &v.texture {
                                    let tsz = tex.size_vec2();
                                    if tsz.y > tsz.x {
                                        let lbl = if v.phone_window_mode {
                                            "Ventana normal"
                                        } else {
                                            "Modo Celular"
                                        };
                                        if ui.button(lbl).clicked() {
                                            v.phone_window_mode = !v.phone_window_mode;
                                            if v.phone_window_mode {
                                                let asp = (tsz.x / tsz.y.max(1.0)).clamp(0.36, 0.72);
                                                let h = 840.0f32;
                                                let w = (h * asp + 6.0).clamp(300.0, 540.0);
                                                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                                                    Vec2::new(w, h),
                                                ));
                                            } else {
                                                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                                                    Vec2::new(1120.0, 740.0),
                                                ));
                                            }
                                        }
                                    }
                                }

                                if ui
                                    .button("Pantalla completa")
                                    .on_hover_text("Pantalla completa (F11)")
                                    .clicked()
                                {
                                    v.is_fullscreen = true;
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                                }

                                if ui.button("Ultra 60 FPS").clicked() {
                                    v.fps = 60;
                                    v.bitrate_kbps = 16000;
                                    v.scale = 1.0;
                                    v.handle.send_stream_config(60, 16000, v.selected_display, 1.0, false);
                                }

                                if ui.button(if v.show_chat { "Ocultar Chat" } else { "Chat" }).clicked() {
                                    v.show_chat = !v.show_chat;
                                }

                                if voice_active {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Colgar").color(Color32::WHITE),
                                            )
                                            .fill(danger),
                                        )
                                        .clicked()
                                    {
                                        v.handle.end_voice_call();
                                    }
                                    if ui
                                        .button(if voice_muted { "Activar Mic" } else { "Silenciar Mic" })
                                        .clicked()
                                    {
                                        v.handle.set_voice_muted(!voice_muted);
                                    }
                                } else if ui.button("Voz").clicked() {
                                    v.handle.start_voice_call();
                                }

                                if permissions.allow_audio {
                                    if voice_active {
                                        ui.label(
                                            RichText::new("Audio PC: Off (Voz)")
                                                .size(11.0)
                                                .color(muted),
                                        );
                                    } else if ui
                                        .button(if v.audio_muted { "Audio: Off" } else { "Audio: On" })
                                        .clicked()
                                    {
                                        v.audio_muted = !v.audio_muted;
                                        v.handle.set_audio_muted(v.audio_muted);
                                    }
                                }
                            });
                        });
                    });
            } else {
                egui::Area::new(egui::Id::new("native_fs_pill"))
                    .anchor(egui::Align2::CENTER_TOP, [0.0, 6.0])
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(15, 23, 42, 220))
                            .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(148, 163, 184, 70)))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("{} • {} FPS", host_name, live_fps))
                                            .size(11.5)
                                            .color(Color32::WHITE),
                                    );
                                    let exit_lbl = if v.phone_window_mode && !v.is_fullscreen {
                                        "Ventana normal"
                                    } else {
                                        "Salir (F11)"
                                    };
                                    if ui.button(exit_lbl).clicked() {
                                        if v.is_fullscreen {
                                            v.is_fullscreen = false;
                                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                                        }
                                        if v.phone_window_mode {
                                            v.phone_window_mode = false;
                                            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                                                Vec2::new(1120.0, 740.0),
                                            ));
                                        }
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("X Desconectar").color(Color32::WHITE),
                                            )
                                            .fill(danger),
                                        )
                                        .clicked()
                                    {
                                        close_viewer = true;
                                    }
                                });
                            });
                    });
            }

            if v.show_chat {
                egui::SidePanel::right("native_viewer_chat")
                    .default_width(280.0)
                    .show(ctx, |ui| {
                        ui.label(RichText::new("Chat P2P Directo").strong().size(13.0));
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height((ui.available_height() - 44.0).max(120.0))
                            .show(ui, |ui| {
                                for (sender, text, is_self) in &chat_msgs {
                                    let who = if *is_self { "Tú" } else { sender.as_str() };
                                    ui.label(RichText::new(format!("{}: {}", who, text)).size(12.0));
                                }
                            });
                        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                            ui.horizontal(|ui| {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut v.chat_input)
                                        .hint_text("Escribe un mensaje...")
                                        .desired_width(ui.available_width() - 62.0),
                                );
                                if ui.button("Enviar").clicked()
                                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                {
                                    let txt = v.chat_input.trim().to_string();
                                    if !txt.is_empty() {
                                        v.handle.send_chat(self.cfg.device_name.clone(), txt);
                                        v.chat_input.clear();
                                    }
                                }
                            });
                        });
                    });
            }

            egui::CentralPanel::default()
                .frame(Frame::new().fill(Color32::from_rgb(2, 6, 23)))
                .show(ctx, |ui| {
                    if status != "connected" {
                        ui.centered_and_justified(|ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(40.0);
                                let title = match status.as_str() {
                                    "waiting_approval" => "Esperando aprobación del equipo remoto...",
                                    "disconnected" => "Desconectado",
                                    _ => "Estableciendo túnel P2P directo...",
                                };
                                ui.label(RichText::new(title).size(18.0).strong().color(Color32::WHITE));
                                ui.add_space(6.0);
                                ui.label(RichText::new(&status_detail).size(13.0).color(muted));
                                if status == "disconnected" || status == "waiting_approval" {
                                    ui.add_space(14.0);
                                    ui.add(
                                        egui::TextEdit::singleline(&mut v.retry_pin)
                                            .hint_text(if status == "waiting_approval" {
                                                "O ingresa PIN / contraseña directa"
                                            } else {
                                                "Ingresa PIN o contraseña"
                                            })
                                            .password(true)
                                            .desired_width(260.0),
                                    );
                                    ui.add_space(6.0);
                                    ui.checkbox(
                                        &mut v.remember_retry_pin,
                                        "Recordar contraseña para este equipo",
                                    );
                                    ui.add_space(10.0);
                                    ui.horizontal(|ui| {
                                        let submit_lbl = if status == "waiting_approval" {
                                            "Conectar con PIN/contraseña"
                                        } else {
                                            "Reintentar conexión"
                                        };
                                        let can_submit = status != "waiting_approval"
                                            || !v.retry_pin.trim().is_empty();
                                        if ui
                                            .add_enabled(
                                                can_submit,
                                                egui::Button::new(
                                                    RichText::new(submit_lbl).color(Color32::WHITE),
                                                )
                                                .fill(Color32::from_rgb(45, 57, 143)),
                                            )
                                            .clicked()
                                        {
                                            let p = v.retry_pin.trim().to_string();
                                            retry_req = Some((
                                                v.target_id.clone(),
                                                if p.is_empty() { None } else { Some(p) },
                                                v.remember_retry_pin,
                                            ));
                                        }
                                        if status == "disconnected"
                                            && ui.button("Solicitar aprobación").clicked()
                                        {
                                            retry_req = Some((v.target_id.clone(), None, false));
                                        }
                                        if ui.button("Volver al panel").clicked() {
                                            close_viewer = true;
                                        }
                                    });
                                }
                            });
                        });
                    } else if let Some(tex) = &v.texture {
                        let avail = ui.available_size();
                        let tex_sz = tex.size_vec2();
                        let aspect = (tex_sz.x / tex_sz.y.max(1.0)).max(0.1);
                        let (draw_w, draw_h) = if avail.x / avail.y.max(1.0) > aspect {
                            (avail.y * aspect, avail.y)
                        } else {
                            (avail.x, avail.x / aspect)
                        };
                        let pad_x = ((avail.x - draw_w) * 0.5).max(0.0);
                        let pad_y = ((avail.y - draw_h) * 0.5).max(0.0);
                        let rect = egui::Rect::from_min_size(
                            ui.min_rect().min + egui::vec2(pad_x, pad_y),
                            egui::vec2(draw_w, draw_h),
                        );
                        let is_portrait = tex_sz.y > tex_sz.x;
                        let mut img = egui::Image::from_texture(egui::load::SizedTexture::new(
                            tex.id(),
                            egui::vec2(draw_w, draw_h),
                        ));
                        if is_portrait {
                            img = img.corner_radius(CornerRadius::same(24));
                        }
                        ui.put(rect, img);

                        if permissions.allow_input && !v.show_chat {
                            let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
                            if let Some(pos) = pointer_pos {
                                if rect.contains(pos) {
                                    // Keep the 0ms native OS hardware cursor visible (AnyDesk/RustDesk style)
                                    // so pointer movement is 100% fluid at native monitor refresh rate.
                                    let nx = ((pos.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
                                    let ny = ((pos.y - rect.min.y) / rect.height().max(1.0)).clamp(0.0, 1.0) as f64;
                                    let moved = (nx - v.last_mouse_pos.0).abs() > 1e-5
                                        || (ny - v.last_mouse_pos.1).abs() > 1e-5;
                                    if moved {
                                        if v.last_mouse_sent.elapsed() >= Duration::from_millis(4) {
                                            v.last_mouse_sent = Instant::now();
                                            v.last_mouse_pos = (nx, ny);
                                            v.pending_mouse_pos = None;
                                            v.handle.send_mouse_move(nx, ny);
                                        } else {
                                            v.pending_mouse_pos = Some((nx, ny));
                                            ctx.request_repaint_after(Duration::from_millis(4));
                                        }
                                    } else if let Some((px, py)) = v.pending_mouse_pos {
                                        if v.last_mouse_sent.elapsed() >= Duration::from_millis(4) {
                                            v.last_mouse_sent = Instant::now();
                                            v.last_mouse_pos = (px, py);
                                            v.pending_mouse_pos = None;
                                            v.handle.send_mouse_move(px, py);
                                        } else {
                                            ctx.request_repaint_after(Duration::from_millis(4));
                                        }
                                    }

                                    let btns = [
                                        (egui::PointerButton::Primary, MouseBtn::Left, 0usize),
                                        (egui::PointerButton::Secondary, MouseBtn::Right, 1usize),
                                        (egui::PointerButton::Middle, MouseBtn::Middle, 2usize),
                                    ];
                                    for (eb, mb, idx) in btns {
                                        let is_down = ctx.input(|i| i.pointer.button_down(eb));
                                        if is_down != v.mouse_down[idx] {
                                            v.mouse_down[idx] = is_down;
                                            v.pending_mouse_pos = None;
                                            v.last_mouse_pos = (nx, ny);
                                            v.handle.send_mouse_button(mb, is_down, nx, ny);
                                        }
                                    }

                                    let scroll = ctx.input(|i| i.raw_scroll_delta);
                                    if scroll.x.abs() > 0.5 || scroll.y.abs() > 0.5 {
                                        v.handle.send_mouse_scroll(
                                            (scroll.x / 20.0).round() as i32,
                                            (-scroll.y / 20.0).round() as i32,
                                        );
                                    }
                                }
                            }

                            // Sync modifier keys (Ctrl, Shift, Alt) from egui::Modifiers since egui
                            // does not emit Event::Key for standalone modifier keys.
                            let (focused, mods, events) =
                                ctx.input(|i| (i.focused, i.modifiers, i.events.clone()));
                            let want_ctrl = focused && mods.ctrl;
                            let want_shift = focused && mods.shift;
                            let want_alt = focused && mods.alt;
                            if want_ctrl != v.mod_ctrl {
                                v.mod_ctrl = want_ctrl;
                                v.handle.send_key_event("ControlLeft".into(), "Control".into(), want_ctrl);
                            }
                            if want_shift != v.mod_shift {
                                v.mod_shift = want_shift;
                                v.handle.send_key_event("ShiftLeft".into(), "Shift".into(), want_shift);
                            }
                            if want_alt != v.mod_alt {
                                v.mod_alt = want_alt;
                                v.handle.send_key_event("AltLeft".into(), "Alt".into(), want_alt);
                            }

                            // Forward keyboard events directly to remote PC
                            for ev in events {
                                match ev {
                                    egui::Event::Key { key, pressed, .. } => {
                                        if key == egui::Key::F11 {
                                            continue;
                                        }
                                        if let Some((code, k)) = egui_key_to_code(key) {
                                            v.handle.send_key_event(code.into(), k.into(), pressed);
                                        }
                                    }
                                    egui::Event::Text(txt) => {
                                        for ch in txt.chars() {
                                            if !ch.is_ascii_alphanumeric() && !ch.is_control() {
                                                let s = ch.to_string();
                                                v.handle.send_key_event(String::new(), s.clone(), true);
                                                v.handle.send_key_event(String::new(), s, false);
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    } else {
                        ui.centered_and_justified(|ui| {
                            ui.label(RichText::new("Esperando primer frame H.264...").color(muted));
                        });
                    }
                });

            if let Some((tid, new_pin, remember)) = retry_req {
                if remember {
                    if let Some(pw) = &new_pin {
                        if let Some(existing) = self.cfg.saved_devices.iter_mut().find(|d| d.id == tid) {
                            existing.pin = Some(pw.clone());
                        } else {
                            self.cfg.saved_devices.push(SavedDevice {
                                id: tid.clone(),
                                name: format_id(&tid),
                                pin: Some(pw.clone()),
                                notes: None,
                                mac_address: None,
                            });
                        }
                        self.cfg.save();
                    }
                }
                self.open_native_viewer(ctx, &tid, new_pin);
            } else if close_viewer {
                if let Some(prev) = self.active_viewer.take() {
                    if prev.is_fullscreen {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    }
                    if prev.phone_window_mode {
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(
                            1120.0, 740.0,
                        )));
                    }
                    prev.handle.disconnect();
                }
            }
        }

        fn switch_to_webview(&mut self, ctx: &egui::Context) {
            self.cfg.preferences.ui_mode = "webview".into();
            self.cfg.save();
            if let Some(v) = self.active_viewer.take() {
                v.handle.disconnect();
            }
            if let Some(a) = self.agent.take() {
                a.stop();
            }
            // CRITICAL: release the single-instance mutex BEFORE spawning `--webview`,
            // otherwise the new WebView2 process sees the lock held and exits immediately!
            crate::single_instance::release();
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).arg("--webview").spawn();
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        fn active_theme_rgb(&self) -> [u8; 3] {
            let hex = if self.show_settings {
                &self.prefs_draft.theme_accent
            } else {
                &self.cfg.preferences.theme_accent
            };
            parse_hex_color(hex)
        }

        fn apply_theme(&self, ctx: &egui::Context) {
            let mut visuals = if self.dark_mode {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            let primary_rgb = self.active_theme_rgb();
            let primary_col = Color32::from_rgb(primary_rgb[0], primary_rgb[1], primary_rgb[2]);

            if self.dark_mode {
                visuals.panel_fill = Color32::from_rgb(10, 14, 26); // --bg-app
                visuals.window_fill = Color32::from_rgb(16, 22, 43); // --bg-sidebar
                visuals.extreme_bg_color = Color32::from_rgb(11, 16, 32); // --bg-input
                visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(20, 28, 54);
                visuals.widgets.noninteractive.fg_stroke =
                    Stroke::new(1.0, Color32::from_rgb(248, 250, 252));
                visuals.widgets.inactive.bg_fill = Color32::from_rgb(24, 34, 64);
                visuals.widgets.hovered.bg_fill = Color32::from_rgb(33, 46, 84);
                visuals.widgets.active.bg_fill = primary_col;
                visuals.selection.bg_fill = primary_col;
            } else {
                visuals.panel_fill = Color32::from_rgb(244, 246, 251);
                visuals.window_fill = Color32::from_rgb(255, 255, 255);
                visuals.extreme_bg_color = Color32::from_rgb(239, 243, 250);
                visuals.widgets.inactive.bg_fill = Color32::from_rgb(239, 243, 250);
                visuals.widgets.hovered.bg_fill = Color32::from_rgb(226, 232, 245);
                visuals.widgets.active.bg_fill = primary_col;
                visuals.selection.bg_fill = primary_col;
            }

            visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
            visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
            visuals.widgets.active.corner_radius = CornerRadius::same(8);
            visuals.window_corner_radius = CornerRadius::same(14);
            ctx.set_visuals(visuals);
        }

        fn card_frame(&self) -> Frame {
            let fill = if self.dark_mode {
                Color32::from_rgb(19, 27, 46)
            } else {
                Color32::WHITE
            };
            let border = if self.dark_mode {
                Color32::from_rgba_unmultiplied(148, 163, 184, 38)
            } else {
                Color32::from_rgba_unmultiplied(15, 23, 42, 26)
            };
            Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(14))
        }
    }

    impl eframe::App for NativeRemoteApp {
        fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
            if self.update_exit_requested.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            self.apply_theme(ctx);
            if self.active_viewer.is_some() {
                if self.widget_mode {
                    self.exit_widget_mode();
                }
                ctx.request_repaint_after(Duration::from_millis(16));
                self.render_native_viewer(ctx);
                return;
            }
            ctx.request_repaint_after(Duration::from_millis(250));

            let primary_rgb = self.active_theme_rgb();
            let primary_fill = Color32::from_rgb(primary_rgb[0], primary_rgb[1], primary_rgb[2]);
            let primary_fg = contrast_text_for(primary_rgb);
            let accent = readable_accent(primary_rgb, self.dark_mode);
            let muted = Color32::from_rgb(148, 163, 184);
            let success = Color32::from_rgb(68, 194, 183);
            let danger = Color32::from_rgb(241, 94, 61);
            let warning = Color32::from_rgb(247, 196, 48);

            let (status, sessions, pending, toast) = {
                let mut st = self.shared.lock().unwrap();
                if let Some((_, until)) = &st.toast {
                    if Instant::now() > *until {
                        st.toast = None;
                    }
                }
                (
                    st.status.clone(),
                    st.sessions.clone(),
                    st.pending.clone(),
                    st.toast.as_ref().map(|(m, _)| m.clone()),
                )
            };

            // Auto-show / auto-close the INDEPENDENT floating host widget window
            // (never resizes or moves the main application window!)
            if let Some(first_session) = sessions.first() {
                if self.cfg.preferences.show_host_widget
                    && self.widget_auto_shown_for.as_deref() != Some(first_session.session_id.as_str())
                {
                    self.widget_auto_shown_for = Some(first_session.session_id.clone());
                    self.enter_widget_mode();
                }
            } else {
                self.widget_auto_shown_for = None;
                if self.widget_mode {
                    self.exit_widget_mode();
                }
            }

            if self.widget_mode && !sessions.is_empty() {
                let s = sessions[0].clone();
                let (voice_active, voice_muted, chat_msgs) = {
                    let st = self.shared.lock().unwrap();
                    (st.voice_active, st.voice_muted, st.chat_messages.clone())
                };
                let widget_h = if self.show_chat { 270.0 } else { 54.0 };
                let widget_id = egui::ViewportId::from_hash_of("rc_native_host_widget");
                let builder = egui::ViewportBuilder::default()
                    .with_title("RemoteConnect Widget")
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_taskbar(false)
                    .with_resizable(false)
                    .with_inner_size(Vec2::new(410.0, widget_h));

                let mut close_widget = false;
                let mut toggle_chat = false;
                let mut disconnect_sid: Option<String> = None;
                let mut voice_cmd: Option<(String, String)> = None;
                let mut send_chat_msg: Option<(String, String)> = None;
                let radius = self.cfg.preferences.widget_border_radius.min(24) as u8;
                let show_chat_btn = self.cfg.preferences.widget_show_chat_button;
                let show_chat_now = self.show_chat;

                ctx.show_viewport_immediate(widget_id, builder, |wctx, _class| {
                    if wctx.input(|i| i.viewport().close_requested()) {
                        close_widget = true;
                    }
                    egui::CentralPanel::default()
                        .frame(
                            Frame::new()
                                .fill(Color32::from_rgb(15, 23, 42))
                                .stroke(Stroke::new(
                                    1.0,
                                    Color32::from_rgba_unmultiplied(56, 189, 248, 120),
                                ))
                                .corner_radius(CornerRadius::same(radius))
                                .inner_margin(Margin::symmetric(10, 8)),
                        )
                        .show(wctx, |ui| {
                            if ui
                                .interact(
                                    ui.max_rect(),
                                    ui.id().with("widget_drag_bg"),
                                    egui::Sense::drag(),
                                )
                                .dragged()
                            {
                                wctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            }
                            ui.horizontal(|ui| {
                                let (dot_rect, _) =
                                    ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
                                ui.painter()
                                    .circle_filled(dot_rect.center(), 4.5, success);
                                ui.label(
                                    RichText::new(&s.viewer_name)
                                        .size(12.5)
                                        .strong()
                                        .color(success),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("X Desconectar")
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(danger),
                                            )
                                            .clicked()
                                        {
                                            disconnect_sid = Some(s.session_id.clone());
                                        }
                                        if ui
                                            .button("-")
                                            .on_hover_text("Ocultar widget flotante")
                                            .clicked()
                                        {
                                            close_widget = true;
                                        }
                                        if show_chat_btn && ui.button("Chat").clicked() {
                                            toggle_chat = true;
                                        }
                                        if voice_active {
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new("Colgar")
                                                            .color(Color32::WHITE),
                                                    )
                                                    .fill(danger),
                                                )
                                                .clicked()
                                            {
                                                voice_cmd =
                                                    Some((s.session_id.clone(), "end".into()));
                                            }
                                            if ui
                                                .button(if voice_muted {
                                                    "Mic Off"
                                                } else {
                                                    "Mic On"
                                                })
                                                .clicked()
                                            {
                                                voice_cmd = Some((
                                                    s.session_id.clone(),
                                                    if voice_muted {
                                                        "unmute".into()
                                                    } else {
                                                        "mute".into()
                                                    },
                                                ));
                                            }
                                        } else if ui.button("Voz").clicked() {
                                            voice_cmd =
                                                Some((s.session_id.clone(), "start".into()));
                                        }
                                    },
                                );
                            });

                            if show_chat_now {
                                ui.add_space(6.0);
                                ui.separator();
                                egui::ScrollArea::vertical()
                                    .max_height(155.0)
                                    .show(ui, |ui| {
                                        for (sender, text, is_self) in &chat_msgs {
                                            let prefix =
                                                if *is_self { "Tú" } else { sender.as_str() };
                                            ui.label(
                                                RichText::new(format!("{}: {}", prefix, text))
                                                    .size(11.5)
                                                    .color(Color32::WHITE),
                                            );
                                        }
                                    });
                                ui.horizontal(|ui| {
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut self.chat_input)
                                            .hint_text("Escribe un mensaje...")
                                            .desired_width(ui.available_width() - 62.0),
                                    );
                                    if ui.button("Enviar").clicked()
                                        || (resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                    {
                                        let txt = self.chat_input.trim().to_string();
                                        if !txt.is_empty() {
                                            send_chat_msg = Some((s.session_id.clone(), txt));
                                            self.chat_input.clear();
                                        }
                                    }
                                });
                            }
                        });
                });

                if close_widget {
                    self.exit_widget_mode();
                }
                if toggle_chat {
                    self.show_chat = !self.show_chat;
                    let next_h = if self.show_chat { 270.0 } else { 54.0 };
                    ctx.send_viewport_cmd_to(
                        widget_id,
                        egui::ViewportCommand::InnerSize(Vec2::new(410.0, next_h)),
                    );
                }
                if let Some(sid) = disconnect_sid {
                    if let Some(a) = &self.agent {
                        a.disconnect_session(sid);
                    }
                }
                if let Some((sid, act)) = voice_cmd {
                    if let Some(a) = &self.agent {
                        a.voice_control(sid, act);
                    }
                }
                if let Some((sid, txt)) = send_chat_msg {
                    if let Some(a) = &self.agent {
                        a.send_chat(sid, self.cfg.device_name.clone(), txt.clone());
                    }
                    self.shared.lock().unwrap().chat_messages.push((
                        self.cfg.device_name.clone(),
                        txt,
                        true,
                    ));
                }
            }

            // ============================================================
            // Left Sidebar
            // ============================================================
            let sidebar_bg = if self.dark_mode {
                Color32::from_rgb(14, 20, 34)
            } else {
                Color32::WHITE
            };
            egui::SidePanel::left("rc_sidebar")
                .exact_width(310.0)
                .resizable(false)
                .frame(Frame::new().fill(sidebar_bg).inner_margin(Margin::same(16)))
                .show(ctx, |ui| {
                    // Brand header
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("RemoteConnect")
                                    .size(18.0)
                                    .strong(),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "Modo Nativo GPU • v{}",
                                    env!("CARGO_PKG_VERSION")
                                ))
                                .size(11.0)
                                .color(muted),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let theme_lbl = if self.dark_mode { "☀ Claro" } else { "🌙 Oscuro" };
                            if ui.button(theme_lbl).clicked() {
                                self.dark_mode = !self.dark_mode;
                            }
                        });
                    });

                    ui.add_space(14.0);

                    // Local Host Identity Card
                    self.card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("ESTE EQUIPO").size(11.0).strong().color(muted));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let (lbl, col) = match status.as_str() {
                                    "online" => ("● En línea", success),
                                    "connecting" => ("● Conectando", warning),
                                    _ => ("● Sin conexión", danger),
                                };
                                ui.label(RichText::new(lbl).size(11.5).strong().color(col));
                            });
                        });

                        ui.add_space(10.0);
                        ui.label(RichText::new("Tu ID de acceso").size(11.0).color(muted));
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format_id(&self.cfg.device_id))
                                    .font(FontId::monospace(21.0))
                                    .strong()
                                    .color(accent),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Copiar").clicked() {
                                    ctx.copy_text(self.cfg.device_id.clone());
                                    self.notify("ID copiado al portapapeles");
                                }
                            });
                        });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                let pin_state = if self.cfg.pin_enabled {
                                    "PIN temporal • activo"
                                } else {
                                    "PIN temporal • pausado"
                                };
                                ui.label(RichText::new(pin_state).size(11.0).color(muted));
                                let shown = if self.show_pin {
                                    self.cfg.pin.as_str()
                                } else {
                                    "••••••"
                                };
                                ui.label(RichText::new(shown).font(FontId::monospace(15.0)).strong());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("↻").on_hover_text("Generar nuevo PIN").clicked() {
                                    self.cfg.pin = generate_pin();
                                    self.cfg.save();
                                    if let Some(a) = &self.agent {
                                        a.update_access(
                                            self.cfg.pin.clone(),
                                            self.cfg.pin_enabled,
                                            self.cfg.custom_password.clone(),
                                            self.cfg.custom_password_enabled,
                                            self.cfg.default_permissions,
                                        );
                                    }
                                    self.notify("Nuevo PIN generado");
                                }
                                if ui.button("Copiar").clicked() {
                                    ctx.copy_text(self.cfg.pin.clone());
                                    self.notify("PIN copiado");
                                }
                                if ui.button(if self.show_pin { "Ocultar" } else { "Ver" }).clicked() {
                                    self.show_pin = !self.show_pin;
                                }
                            });
                        });

                        ui.add_space(8.0);
                        let pw_text = if self.cfg.custom_password_enabled {
                            "🔒 Contraseña fija activa"
                        } else {
                            "🔓 Sin contraseña fija"
                        };
                        ui.label(RichText::new(pw_text).size(11.5).color(muted));

                        ui.add_space(8.0);
                        if ui
                            .add_sized([ui.available_width(), 30.0], egui::Button::new("Contraseña, PIN y Permisos"))
                            .clicked()
                        {
                            self.pin_draft = self.cfg.pin.clone();
                            self.pin_enabled_draft = self.cfg.pin_enabled;
                            self.custom_pw_draft =
                                self.cfg.custom_password.clone().unwrap_or_default();
                            self.custom_pw_enabled_draft = self.cfg.custom_password_enabled;
                            self.perms_draft = self.cfg.default_permissions;
                            self.show_access_modal = true;
                        }

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);
                        if ui
                            .checkbox(&mut self.autostart_enabled, "Iniciar con Windows (2do plano)")
                            .changed()
                        {
                            match autostart::set_enabled(self.autostart_enabled) {
                                Ok(v) => {
                                    self.autostart_enabled = v;
                                    self.notify(if v {
                                        "Inicio automático con Windows activado"
                                    } else {
                                        "Inicio automático desactivado"
                                    });
                                }
                                Err(_) => self.notify("No se pudo cambiar el inicio automático"),
                            }
                        }
                    });

                    // Active incoming sessions
                    if !sessions.is_empty() {
                        let (voice_active, voice_muted, chat_msgs) = {
                            let st = self.shared.lock().unwrap();
                            (st.voice_active, st.voice_muted, st.chat_messages.clone())
                        };
                        ui.add_space(10.0);
                        for s in &sessions {
                            Frame::new()
                                .fill(Color32::from_rgba_unmultiplied(34, 197, 94, 28))
                                .stroke(Stroke::new(1.0, success))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("● En control: {}", s.viewer_name))
                                                .size(12.0)
                                                .strong()
                                                .color(success),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("✕ Desconectar").color(Color32::WHITE),
                                                        )
                                                        .fill(danger),
                                                    )
                                                    .clicked()
                                                {
                                                    if let Some(a) = &self.agent {
                                                        a.disconnect_session(s.session_id.clone());
                                                    }
                                                }
                                                if ui.button("Widget").on_hover_text("Mostrar ventana flotante independiente").clicked() {
                                                    self.enter_widget_mode();
                                                }
                                                if ui.button("Chat").clicked() {
                                                    self.show_chat = !self.show_chat;
                                                }
                                                if voice_active {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new("Colgar").color(Color32::WHITE),
                                                            )
                                                            .fill(danger),
                                                        )
                                                        .clicked()
                                                    {
                                                        if let Some(a) = &self.agent {
                                                            a.voice_control(s.session_id.clone(), "end".into());
                                                        }
                                                    }
                                                    let mic_lbl = if voice_muted { "Activar Mic" } else { "Silenciar Mic" };
                                                    if ui.button(mic_lbl).clicked() {
                                                        if let Some(a) = &self.agent {
                                                            a.voice_control(
                                                                s.session_id.clone(),
                                                                if voice_muted { "unmute".into() } else { "mute".into() },
                                                            );
                                                        }
                                                    }
                                                } else if ui.button("Voz").clicked() {
                                                    if let Some(a) = &self.agent {
                                                        a.voice_control(s.session_id.clone(), "start".into());
                                                    }
                                                }
                                            },
                                        );
                                    });

                                    if self.show_chat {
                                        ui.add_space(6.0);
                                        egui::ScrollArea::vertical()
                                            .max_height(140.0)
                                            .show(ui, |ui| {
                                                if chat_msgs.is_empty() {
                                                    ui.label(
                                                        RichText::new("Chat P2P cifrado directo")
                                                            .size(11.0)
                                                            .color(muted),
                                                    );
                                                } else {
                                                    for (sender, text, is_self) in &chat_msgs {
                                                        let prefix = if *is_self { "Tú" } else { sender.as_str() };
                                                        ui.label(
                                                            RichText::new(format!("{}: {}", prefix, text))
                                                                .size(11.5),
                                                        );
                                                    }
                                                }
                                            });
                                        ui.horizontal(|ui| {
                                            let resp = ui.add(
                                                egui::TextEdit::singleline(&mut self.chat_input)
                                                    .hint_text("Escribe un mensaje...")
                                                    .desired_width(ui.available_width() - 62.0),
                                            );
                                            let send_clicked = ui.button("Enviar").clicked()
                                                || (resp.lost_focus()
                                                    && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                                            if send_clicked {
                                                let txt = self.chat_input.trim().to_string();
                                                if !txt.is_empty() {
                                                    if let Some(a) = &self.agent {
                                                        a.send_chat(
                                                            s.session_id.clone(),
                                                            self.cfg.device_name.clone(),
                                                            txt.clone(),
                                                        );
                                                    }
                                                    self.shared.lock().unwrap().chat_messages.push((
                                                        self.cfg.device_name.clone(),
                                                        txt,
                                                        true,
                                                    ));
                                                    self.chat_input.clear();
                                                }
                                            }
                                        });
                                    }
                                });
                        }
                    }

                    // Bottom Server Card
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        self.card_frame().show(ui, |ui| {
                            ui.label(
                                RichText::new("SERVIDOR PROPIO (RUST)")
                                    .size(10.5)
                                    .strong()
                                    .color(muted),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(&self.cfg.server_url)
                                    .font(FontId::monospace(11.0))
                                    .color(muted),
                            );
                            ui.add_space(8.0);
                            if ui
                                .add_sized(
                                    [ui.available_width(), 28.0],
                                    egui::Button::new("Configurar servidor / preferencias"),
                                )
                                .clicked()
                            {
                                self.prefs_draft = self.cfg.preferences.clone();
                                self.server_url_draft = self.cfg.server_url.clone();
                                self.device_name_draft = self.cfg.device_name.clone();
                                self.auth_token_draft =
                                    self.cfg.auth_token.clone().unwrap_or_default();
                                self.settings_tab = SettingsTab::Server;
                                self.show_settings = true;
                            }
                        });
                    });
                });

            // ============================================================
            // Topbar
            // ============================================================
            egui::TopBottomPanel::top("rc_topbar")
                .exact_height(52.0)
                .frame(Frame::new().fill(sidebar_bg).inner_margin(Margin::symmetric(20, 10)))
                .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.label(RichText::new(&self.cfg.device_name).size(14.5).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("⚙ Configuración").clicked() {
                                self.prefs_draft = self.cfg.preferences.clone();
                                self.server_url_draft = self.cfg.server_url.clone();
                                self.device_name_draft = self.cfg.device_name.clone();
                                self.auth_token_draft =
                                    self.cfg.auth_token.clone().unwrap_or_default();
                                self.settings_tab = SettingsTab::General;
                                self.show_settings = true;
                            }
                            if ui
                                .button("Cambiar a WebView2")
                                .on_hover_text("Reiniciar usando la interfaz WebView2")
                                .clicked()
                            {
                                self.switch_to_webview(ctx);
                            }
                            let upd_snapshot = self.update_info.lock().ok().and_then(|g| g.clone());
                            if let Some(info) = upd_snapshot {
                                if info.has_update {
                                    let is_updating = self.updating_app.load(Ordering::SeqCst);
                                    let lbl = if is_updating {
                                        "Actualizando...".to_string()
                                    } else {
                                        format!("⬇ Actualizar a {}", info.latest_tag)
                                    };
                                    if ui
                                        .add_enabled(
                                            !is_updating,
                                            egui::Button::new(RichText::new(lbl).color(Color32::WHITE))
                                                .fill(success),
                                        )
                                        .clicked()
                                    {
                                        self.trigger_update(info.windows_url);
                                    }
                                }
                            }
                            ui.label(
                                RichText::new("🔒 Cifrado E2E AES-256-GCM")
                                    .size(11.5)
                                    .color(success),
                            );
                        });
                    });
                });

            // ============================================================
            // Main Workspace
            // ============================================================
            egui::CentralPanel::default()
                .frame(
                    Frame::new()
                        .fill(ctx.style().visuals.panel_fill)
                        .inner_margin(Margin::same(24)),
                )
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        // Connect Hero Card
                        self.card_frame().show(ui, |ui| {
                            ui.label(
                                RichText::new("Controlar dispositivo remoto")
                                    .size(20.0)
                                    .strong(),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Conéctate a cualquier equipo ingresando su ID de 9 dígitos. Video H.264, conexión directa P2P WebRTC y cifrado de extremo a extremo.",
                                )
                                .size(12.5)
                                .color(muted),
                            );
                            ui.add_space(12.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.target_id_input)
                                        .hint_text("ID del dispositivo (ej. 482 910 374)")
                                        .desired_width(240.0),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.target_pin_input)
                                        .hint_text("Contraseña o PIN")
                                        .password(true)
                                        .desired_width(170.0),
                                );
                                if ui
                                    .add_sized(
                                        [120.0, 30.0],
                                        egui::Button::new(
                                            RichText::new("▶ Conectar")
                                                .strong()
                                                .color(primary_fg),
                                        )
                                        .fill(primary_fill),
                                    )
                                    .clicked()
                                {
                                    let id = self.target_id_input.clone();
                                    let clean_id: String =
                                        id.chars().filter(|c| c.is_alphanumeric()).collect();
                                    let pw = self.target_pin_input.trim().to_string();
                                    if !clean_id.is_empty() && self.remember_password && !pw.is_empty() {
                                        if let Some(existing) = self
                                            .cfg
                                            .saved_devices
                                            .iter_mut()
                                            .find(|d| d.id == clean_id)
                                        {
                                            existing.pin = Some(pw.clone());
                                        } else {
                                            self.cfg.saved_devices.push(SavedDevice {
                                                id: clean_id.clone(),
                                                name: format_id(&clean_id),
                                                pin: Some(pw.clone()),
                                                notes: None,
                                                mac_address: None,
                                            });
                                        }
                                        self.cfg.save();
                                    }
                                    let pw_opt = if pw.is_empty() { None } else { Some(pw) };
                                    self.open_native_viewer(ctx, &id, pw_opt);
                                }
                            });
                            ui.add_space(6.0);
                            ui.checkbox(
                                &mut self.remember_password,
                                "Recordar contraseña para este equipo (conexión directa)",
                            );
                        });

                        ui.add_space(20.0);

                        // Saved Devices Header
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Dispositivos guardados ({})",
                                    self.cfg.saved_devices.len()
                                ))
                                .size(15.0)
                                .strong(),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("+ Guardar equipo").clicked() {
                                    self.show_add_device = true;
                                }
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.device_query)
                                        .hint_text("Buscar equipo...")
                                        .desired_width(180.0),
                                );
                            });
                        });

                        ui.add_space(12.0);

                        let q = self.device_query.trim().to_lowercase();
                        let devices: Vec<SavedDevice> = self
                            .cfg
                            .saved_devices
                            .iter()
                            .filter(|d| {
                                q.is_empty()
                                    || d.name.to_lowercase().contains(&q)
                                    || d.id.to_lowercase().contains(&q)
                            })
                            .cloned()
                            .collect();

                        if devices.is_empty() {
                            self.card_frame().show(ui, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(16.0);
                                    ui.label(
                                        RichText::new("No hay dispositivos guardados")
                                            .size(14.0)
                                            .strong(),
                                    );
                                    ui.label(
                                        RichText::new(
                                            "Agrega tus PCs para conectarte en un solo clic.",
                                        )
                                        .size(12.0)
                                        .color(muted),
                                    );
                                    ui.add_space(16.0);
                                });
                            });
                        } else {
                            let mut to_delete: Option<String> = None;
                            egui::Grid::new("saved_devices_grid")
                                .num_columns(3)
                                .spacing(Vec2::new(14.0, 14.0))
                                .show(ui, |ui| {
                                    for (idx, dev) in devices.iter().enumerate() {
                                        self.card_frame().show(ui, |ui| {
                                            ui.set_width(240.0);
                                            ui.label(RichText::new(&dev.name).size(14.0).strong());
                                            ui.label(
                                                RichText::new(format_id(&dev.id))
                                                    .font(FontId::monospace(12.5))
                                                    .color(accent),
                                            );
                                            ui.add_space(6.0);
                                            let sub = if dev.pin.is_some() {
                                                "🔑 Acceso rápido guardado"
                                            } else {
                                                "Requiere aprobación"
                                            };
                                            ui.label(RichText::new(sub).size(11.0).color(muted));
                                            ui.add_space(8.0);
                                            ui.horizontal(|ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("▶ Conectar")
                                                                .color(Color32::WHITE),
                                                        )
                                                        .fill(Color32::from_rgb(2, 132, 199)),
                                                    )
                                                    .clicked()
                                                {
                                                    let did = dev.id.clone();
                                                    let dpin = dev.pin.clone();
                                                    self.open_native_viewer(ctx, &did, dpin);
                                                }
                                                if ui.button("Eliminar").clicked() {
                                                    to_delete = Some(dev.id.clone());
                                                }
                                            });
                                        });
                                        if (idx + 1) % 3 == 0 {
                                            ui.end_row();
                                        }
                                    }
                                });
                            if let Some(id) = to_delete {
                                self.cfg.saved_devices.retain(|d| d.id != id);
                                self.cfg.save();
                                self.notify("Dispositivo eliminado");
                            }
                        }
                    });
                });

            // ============================================================
            // Incoming Connection Approval Modal
            // ============================================================
            if let Some(mut req) = pending {
                let mut decided = false;
                let mut accepted = false;
                egui::Window::new("Solicitud de conexión entrante")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(
                            RichText::new(format!("{} desea conectarse a este equipo", req.viewer_name))
                                .size(14.0)
                                .strong(),
                        );
                        ui.add_space(8.0);
                        ui.checkbox(&mut req.perms.allow_input, "Permitir control de mouse y teclado");
                        ui.checkbox(&mut req.perms.allow_audio, "Permitir audio del sistema");
                        ui.checkbox(&mut req.perms.allow_clipboard, "Permitir portapapeles");
                        ui.checkbox(&mut req.perms.allow_file_transfer, "Permitir transferencia de archivos");
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("Rechazar").color(Color32::WHITE))
                                        .fill(danger),
                                )
                                .clicked()
                            {
                                decided = true;
                                accepted = false;
                            }
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("Aceptar").color(Color32::WHITE))
                                        .fill(success),
                                )
                                .clicked()
                            {
                                decided = true;
                                accepted = true;
                            }
                        });
                    });

                if decided {
                    if let Some(a) = &self.agent {
                        a.respond_approval(req.session_id.clone(), accepted, req.perms);
                    }
                    self.shared.lock().unwrap().pending = None;
                } else if let Ok(mut st) = self.shared.lock() {
                    st.pending = Some(req);
                }
            }

            // ============================================================
            // Settings Modal
            // ============================================================
            if self.show_settings {
                let mut open = self.show_settings;
                egui::Window::new("Configuración")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .default_width(520.0)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.settings_tab, SettingsTab::General, "General");
                            ui.selectable_value(
                                &mut self.settings_tab,
                                SettingsTab::Media,
                                "Grabaciones y Video",
                            );
                            ui.selectable_value(&mut self.settings_tab, SettingsTab::Server, "Servidor");
                        });
                        ui.separator();
                        ui.add_space(8.0);

                        match self.settings_tab {
                            SettingsTab::General => {
                                if ui
                                    .checkbox(
                                        &mut self.autostart_enabled,
                                        "Iniciar automáticamente con Windows (System Tray)",
                                    )
                                    .changed()
                                {
                                    let _ = autostart::set_enabled(self.autostart_enabled);
                                }
                                ui.checkbox(
                                    &mut self.prefs_draft.minimize_to_tray,
                                    "Minimizar al System Tray al cerrar",
                                );
                                ui.checkbox(
                                    &mut self.prefs_draft.show_host_widget,
                                    "Mostrar widget flotante al recibir conexión",
                                );
                                if self.prefs_draft.show_host_widget {
                                    ui.indent("widget_prefs_indent", |ui| {
                                        ui.add(
                                            egui::Slider::new(
                                                &mut self.prefs_draft.widget_border_radius,
                                                0..=24,
                                            )
                                            .text("Esquinas redondeadas (px)"),
                                        );
                                        ui.add(
                                            egui::Slider::new(
                                                &mut self.prefs_draft.widget_opacity,
                                                35..=100,
                                            )
                                            .text("Opacidad del widget (%)"),
                                        );
                                        ui.horizontal(|ui| {
                                            ui.label("Posición:");
                                            egui::ComboBox::from_id_salt("widget_pos_combo")
                                                .selected_text(
                                                    match self.prefs_draft.widget_position.as_str() {
                                                        "bottom_left" => "Abajo izquierda",
                                                        "top_right" => "Arriba derecha",
                                                        "top_left" => "Arriba izquierda",
                                                        _ => "Abajo derecha",
                                                    },
                                                )
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        &mut self.prefs_draft.widget_position,
                                                        "bottom_right".into(),
                                                        "Abajo derecha",
                                                    );
                                                    ui.selectable_value(
                                                        &mut self.prefs_draft.widget_position,
                                                        "bottom_left".into(),
                                                        "Abajo izquierda",
                                                    );
                                                    ui.selectable_value(
                                                        &mut self.prefs_draft.widget_position,
                                                        "top_right".into(),
                                                        "Arriba derecha",
                                                    );
                                                    ui.selectable_value(
                                                        &mut self.prefs_draft.widget_position,
                                                        "top_left".into(),
                                                        "Arriba izquierda",
                                                    );
                                                });
                                        });
                                        ui.checkbox(
                                            &mut self.prefs_draft.widget_compact,
                                            "Widget en modo compacto (solo iconos)",
                                        );
                                        ui.checkbox(
                                            &mut self.prefs_draft.widget_show_chat_button,
                                            "Mostrar botón de chat rápido en el widget",
                                        );
                                    });
                                }
                                ui.checkbox(&mut self.dark_mode, "Tema oscuro");
                                ui.add_space(4.0);
                                ui.label(RichText::new("Color principal (colores del logo o personalizado):").size(12.0));
                                ui.horizontal_wrapped(|ui| {
                                    let presets = [
                                        ("Azul marino", "#2D398F", Color32::from_rgb(45, 57, 143)),
                                        ("Celeste", "#44C2B7", Color32::from_rgb(68, 194, 183)),
                                        ("Morado", "#7A39CB", Color32::from_rgb(122, 57, 203)),
                                        ("Naranja", "#F15E3D", Color32::from_rgb(241, 94, 61)),
                                        ("Mostaza", "#F7C430", Color32::from_rgb(247, 196, 48)),
                                    ];
                                    for (name, hex, col) in presets {
                                        let selected = self.prefs_draft.theme_accent.eq_ignore_ascii_case(hex);
                                        let lbl_fg = contrast_text_for([col.r(), col.g(), col.b()]);
                                        let mut btn = egui::Button::new(
                                            RichText::new(name).size(11.5).color(lbl_fg),
                                        )
                                        .fill(col);
                                        if selected {
                                            btn = btn.stroke(Stroke::new(2.0, Color32::WHITE));
                                        }
                                        if ui.add(btn).clicked() {
                                            self.prefs_draft.theme_accent = hex.into();
                                        }
                                    }
                                    let mut rgb = parse_hex_color(&self.prefs_draft.theme_accent);
                                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                                        self.prefs_draft.theme_accent =
                                            format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                                    }
                                });
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Notificaciones (Toasts):").strong().size(12.5));
                                    if ui.button("Probar").clicked() {
                                        let dur = Duration::from_millis(
                                            self.prefs_draft.toast_duration_ms.clamp(1500, 15_000) as u64,
                                        );
                                        if let Ok(mut st) = self.shared.lock() {
                                            st.toast = Some((
                                                "Notificación de prueba • RemoteConnect".into(),
                                                Instant::now() + dur,
                                            ));
                                        }
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Posición:");
                                    let pos_lbl = match self.prefs_draft.toast_position.as_str() {
                                        "top_left" => "Arriba izquierda",
                                        "top_center" => "Arriba centro",
                                        "bottom_right" => "Abajo derecha",
                                        "bottom_left" => "Abajo izquierda",
                                        "bottom_center" => "Abajo centro",
                                        _ => "Arriba derecha",
                                    };
                                    egui::ComboBox::from_id_salt("toast_pos_cb")
                                        .selected_text(pos_lbl)
                                        .show_ui(ui, |ui| {
                                            for (val, lbl) in [
                                                ("top_right", "Arriba derecha"),
                                                ("top_left", "Arriba izquierda"),
                                                ("top_center", "Arriba centro"),
                                                ("bottom_right", "Abajo derecha"),
                                                ("bottom_left", "Abajo izquierda"),
                                                ("bottom_center", "Abajo centro"),
                                            ] {
                                                ui.selectable_value(
                                                    &mut self.prefs_draft.toast_position,
                                                    val.into(),
                                                    lbl,
                                                );
                                            }
                                        });
                                    ui.label("Estilo:");
                                    let sty_lbl = match self.prefs_draft.toast_style.as_str() {
                                        "solid" => "Sólido",
                                        "bordered" => "Borde luminoso",
                                        "minimal" => "Minimalista",
                                        _ => "Cristal",
                                    };
                                    egui::ComboBox::from_id_salt("toast_style_cb")
                                        .selected_text(sty_lbl)
                                        .show_ui(ui, |ui| {
                                            for (val, lbl) in [
                                                ("glass", "Cristal"),
                                                ("solid", "Sólido"),
                                                ("bordered", "Borde luminoso"),
                                                ("minimal", "Minimalista"),
                                            ] {
                                                ui.selectable_value(
                                                    &mut self.prefs_draft.toast_style,
                                                    val.into(),
                                                    lbl,
                                                );
                                            }
                                        });
                                });
                                ui.add(
                                    egui::Slider::new(&mut self.prefs_draft.toast_opacity, 25..=100)
                                        .text("Opacidad del toast (%)"),
                                );
                                let mut dur_secs =
                                    (self.prefs_draft.toast_duration_ms.clamp(1500, 15_000) as f32) / 1000.0;
                                if ui
                                    .add(
                                        egui::Slider::new(&mut dur_secs, 1.5..=15.0)
                                            .step_by(0.5)
                                            .text("Duración (s)"),
                                    )
                                    .changed()
                                {
                                    self.prefs_draft.toast_duration_ms = (dur_secs * 1000.0).round() as u32;
                                }
                                ui.horizontal(|ui| {
                                    ui.label("Fondo:");
                                    let mut bg_rgb = parse_hex_color_opt(&self.prefs_draft.toast_bg_color)
                                        .unwrap_or(if self.dark_mode { [16, 22, 43] } else { [255, 255, 255] });
                                    if ui.color_edit_button_srgb(&mut bg_rgb).changed() {
                                        self.prefs_draft.toast_bg_color =
                                            format!("#{:02X}{:02X}{:02X}", bg_rgb[0], bg_rgb[1], bg_rgb[2]);
                                    }
                                    ui.label("Acento:");
                                    let mut ac_rgb = parse_hex_color_opt(&self.prefs_draft.toast_accent_color)
                                        .unwrap_or_else(|| parse_hex_color(&self.prefs_draft.theme_accent));
                                    if ui.color_edit_button_srgb(&mut ac_rgb).changed() {
                                        self.prefs_draft.toast_accent_color =
                                            format!("#{:02X}{:02X}{:02X}", ac_rgb[0], ac_rgb[1], ac_rgb[2]);
                                    }
                                    ui.label("Texto:");
                                    let mut tx_rgb = parse_hex_color_opt(&self.prefs_draft.toast_text_color)
                                        .unwrap_or(if self.dark_mode { [248, 250, 252] } else { [15, 23, 42] });
                                    if ui.color_edit_button_srgb(&mut tx_rgb).changed() {
                                        self.prefs_draft.toast_text_color =
                                            format!("#{:02X}{:02X}{:02X}", tx_rgb[0], tx_rgb[1], tx_rgb[2]);
                                    }
                                    if ui.button("Auto").clicked() {
                                        self.prefs_draft.toast_bg_color.clear();
                                        self.prefs_draft.toast_accent_color.clear();
                                        self.prefs_draft.toast_text_color.clear();
                                    }
                                });
                                ui.add_space(6.0);
                                if !shortcut::exists() {
                                    if ui
                                        .button("➕ Crear acceso directo en el Escritorio")
                                        .clicked()
                                    {
                                        match shortcut::create() {
                                            Ok(_) => self.notify("Acceso directo creado en el Escritorio"),
                                            Err(e) => self.notify(e),
                                        }
                                    }
                                } else {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("✓ Acceso directo en el Escritorio ya creado")
                                                .size(11.5)
                                                .color(success),
                                        );
                                        if ui.button("↻ Actualizar icono").clicked() {
                                            match shortcut::create() {
                                                Ok(_) => self.notify("Icono del acceso directo actualizado"),
                                                Err(e) => self.notify(e),
                                            }
                                        }
                                    });
                                }
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    let is_checking = self.checking_update.load(Ordering::SeqCst);
                                    let is_updating = self.updating_app.load(Ordering::SeqCst);
                                    if ui
                                        .add_enabled(
                                            !is_checking && !is_updating,
                                            egui::Button::new(if is_checking {
                                                "Buscando actualizaciones..."
                                            } else {
                                                "↻ Buscar actualizaciones"
                                            }),
                                        )
                                        .clicked()
                                    {
                                        self.check_updates(true);
                                    }
                                    let upd = self.update_info.lock().ok().and_then(|g| g.clone());
                                    if let Some(info) = upd {
                                        if info.has_update {
                                            if ui
                                                .add_enabled(
                                                    !is_updating,
                                                    egui::Button::new(
                                                        RichText::new(format!(
                                                            "⬇ Instalar {}",
                                                            info.latest_tag
                                                        ))
                                                        .color(Color32::WHITE),
                                                    )
                                                    .fill(success),
                                                )
                                                .clicked()
                                            {
                                                self.trigger_update(info.windows_url);
                                            }
                                        } else {
                                            ui.label(
                                                RichText::new(format!(
                                                    "✓ v{} actualizada",
                                                    info.current_version
                                                ))
                                                .size(11.5)
                                                .color(success),
                                            );
                                        }
                                    }
                                });
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.label("Modo de interfaz:");
                                    egui::ComboBox::from_id_salt("ui_mode_combo")
                                        .selected_text(match self.prefs_draft.ui_mode.as_str() {
                                            "webview" => "WebView2 (Completa)",
                                            "native" => "Nativo GPU (Sin WebView2)",
                                            _ => "Automático",
                                        })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut self.prefs_draft.ui_mode,
                                                "auto".to_string(),
                                                "Automático",
                                            );
                                            ui.selectable_value(
                                                &mut self.prefs_draft.ui_mode,
                                                "webview".to_string(),
                                                "WebView2 (Completa)",
                                            );
                                            ui.selectable_value(
                                                &mut self.prefs_draft.ui_mode,
                                                "native".to_string(),
                                                "Nativo GPU (Sin WebView2)",
                                            );
                                        });
                                });
                            }
                            SettingsTab::Media => {
                                ui.label("Carpeta de grabaciones locales (.webm):");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.prefs_draft.recordings_dir)
                                            .desired_width(360.0),
                                    );
                                    if ui.button("Abrir").clicked() {
                                        let dir = if self.prefs_draft.recordings_dir.trim().is_empty() {
                                            default_recordings_dir()
                                        } else {
                                            self.prefs_draft.recordings_dir.clone()
                                        };
                                        let _ = std::fs::create_dir_all(&dir);
                                        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
                                    }
                                });
                                ui.add_space(8.0);
                                ui.add(
                                    egui::Slider::new(&mut self.prefs_draft.default_fps, 10..=60)
                                        .text("FPS predeterminados"),
                                );
                                ui.add(
                                    egui::Slider::new(
                                        &mut self.prefs_draft.default_bitrate_kbps,
                                        500..=20000,
                                    )
                                    .text("Bitrate H.264 (kbps)"),
                                );
                                ui.checkbox(
                                    &mut self.prefs_draft.mute_audio_on_connect,
                                    "Silenciar audio al conectar",
                                );
                            }
                            SettingsTab::Server => {
                                ui.label("Nombre de este equipo:");
                                ui.text_edit_singleline(&mut self.device_name_draft);
                                ui.label("URL WebSocket del servidor:");
                                ui.text_edit_singleline(&mut self.server_url_draft);
                                ui.label("Token del servidor (opcional):");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.auth_token_draft)
                                        .password(true),
                                );
                                ui.add_space(10.0);
                                ui.separator();
                                ui.label("Túnel VPN / Servidor Relay TURN (opcional):");
                                ui.label("URLs TURN (ej. turn:host:3478, turns:host:443?transport=tcp):");
                                ui.text_edit_singleline(&mut self.prefs_draft.turn_urls);
                                ui.label("Usuario TURN:");
                                ui.text_edit_singleline(&mut self.prefs_draft.turn_username);
                                ui.label("Contraseña / Credential TURN:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.prefs_draft.turn_credential)
                                        .password(true),
                                );
                                ui.checkbox(
                                    &mut self.prefs_draft.force_turn_relay,
                                    "Forzar modo Relay TURN (para VPNs estrictas)",
                                );
                            }
                        }

                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Guardar cambios").color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(2, 132, 199)),
                                )
                                .clicked()
                            {
                                let switched_to_webview = self.prefs_draft.ui_mode == "webview";
                                if self.prefs_draft.recordings_dir.trim().is_empty() {
                                    self.prefs_draft.recordings_dir = default_recordings_dir();
                                }
                                let server_changed =
                                    self.server_url_draft.trim() != self.cfg.server_url
                                        || self.device_name_draft.trim() != self.cfg.device_name
                                        || self.prefs_draft.turn_urls != self.cfg.preferences.turn_urls
                                        || self.prefs_draft.turn_username
                                            != self.cfg.preferences.turn_username
                                        || self.prefs_draft.turn_credential
                                            != self.cfg.preferences.turn_credential
                                        || self.prefs_draft.force_turn_relay
                                            != self.cfg.preferences.force_turn_relay;
                                self.cfg.preferences = self.prefs_draft.clone();
                                self.cfg.server_url = self.server_url_draft.trim().to_string();
                                self.cfg.device_name = self.device_name_draft.trim().to_string();
                                self.cfg.auth_token =
                                    Some(self.auth_token_draft.trim().to_string())
                                        .filter(|s| !s.is_empty());
                                self.cfg.save();
                                if server_changed {
                                    self.restart_agent();
                                }
                                self.notify("Configuración guardada");
                                if switched_to_webview {
                                    self.switch_to_webview(ctx);
                                }
                            }
                            if ui.button("Cerrar").clicked() {
                                self.show_settings = false;
                            }
                        });
                    });
                if !open {
                    self.show_settings = false;
                }
            }

            // ============================================================
            // Access & Permissions Modal
            // ============================================================
            if self.show_access_modal {
                let mut open = self.show_access_modal;
                egui::Window::new("Contraseña, PIN y Permisos")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.checkbox(&mut self.pin_enabled_draft, "Acceso con PIN temporal");
                        if self.pin_enabled_draft {
                            ui.text_edit_singleline(&mut self.pin_draft);
                        }
                        ui.add_space(6.0);
                        ui.checkbox(
                            &mut self.custom_pw_enabled_draft,
                            "Acceso directo con contraseña fija",
                        );
                        if self.custom_pw_enabled_draft {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.custom_pw_draft)
                                    .password(true),
                            );
                        }
                        ui.add_space(8.0);
                        ui.separator();
                        ui.checkbox(&mut self.perms_draft.allow_input, "Control de mouse y teclado");
                        ui.checkbox(&mut self.perms_draft.allow_audio, "Audio remoto");
                        ui.checkbox(&mut self.perms_draft.allow_clipboard, "Portapapeles Ctrl+C/V");
                        ui.checkbox(&mut self.perms_draft.allow_file_transfer, "Transferencia de archivos");
                        ui.add_space(10.0);
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Guardar").color(Color32::WHITE))
                                    .fill(Color32::from_rgb(2, 132, 199)),
                            )
                            .clicked()
                        {
                            self.cfg.pin = self.pin_draft.trim().to_string();
                            self.cfg.pin_enabled = self.pin_enabled_draft;
                            self.cfg.custom_password =
                                Some(self.custom_pw_draft.trim().to_string())
                                    .filter(|s| !s.is_empty());
                            self.cfg.custom_password_enabled = self.custom_pw_enabled_draft
                                && self.cfg.custom_password.is_some();
                            self.cfg.default_permissions = self.perms_draft;
                            self.cfg.save();
                            if let Some(a) = &self.agent {
                                a.update_access(
                                    self.cfg.pin.clone(),
                                    self.cfg.pin_enabled,
                                    self.cfg.custom_password.clone(),
                                    self.cfg.custom_password_enabled,
                                    self.cfg.default_permissions,
                                );
                            }
                            self.show_access_modal = false;
                            self.notify("Seguridad y permisos guardados");
                        }
                    });
                if !open {
                    self.show_access_modal = false;
                }
            }

            // ============================================================
            // Add Saved Device Modal
            // ============================================================
            if self.show_add_device {
                let mut open = self.show_add_device;
                egui::Window::new("Guardar equipo")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label("Nombre:");
                        ui.text_edit_singleline(&mut self.new_dev_name);
                        ui.label("ID del dispositivo:");
                        ui.text_edit_singleline(&mut self.new_dev_id);
                        ui.label("PIN / Contraseña (opcional):");
                        ui.add(egui::TextEdit::singleline(&mut self.new_dev_pin).password(true));
                        ui.add_space(10.0);
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Guardar").color(Color32::WHITE))
                                    .fill(Color32::from_rgb(2, 132, 199)),
                            )
                            .clicked()
                        {
                            let clean = normalize_device_id(&self.new_dev_id);
                            if !clean.is_empty() && !self.new_dev_name.trim().is_empty() {
                                let dev = SavedDevice {
                                    id: clean.clone(),
                                    name: self.new_dev_name.trim().to_string(),
                                    pin: Some(self.new_dev_pin.trim().to_string())
                                        .filter(|s| !s.is_empty()),
                                    notes: None,
                                    mac_address: None,
                                };
                                self.cfg.saved_devices.retain(|d| d.id != clean);
                                self.cfg.saved_devices.push(dev);
                                self.cfg.save();
                                self.new_dev_name.clear();
                                self.new_dev_id.clear();
                                self.new_dev_pin.clear();
                                self.show_add_device = false;
                                self.notify("Dispositivo guardado");
                            }
                        }
                    });
                if !open {
                    self.show_add_device = false;
                }
            }

            // Toast notification (configurable position, transparency, style, colors & duration)
            if let Some(msg) = toast {
                let tp = if self.show_settings {
                    &self.prefs_draft
                } else {
                    &self.cfg.preferences
                };
                let (anchor, offset) = match tp.toast_position.as_str() {
                    "top_left" => (egui::Align2::LEFT_TOP, [18.0, 18.0]),
                    "top_center" => (egui::Align2::CENTER_TOP, [0.0, 18.0]),
                    "bottom_right" => (egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0]),
                    "bottom_left" => (egui::Align2::LEFT_BOTTOM, [18.0, -18.0]),
                    "bottom_center" => (egui::Align2::CENTER_BOTTOM, [0.0, -18.0]),
                    _ => (egui::Align2::RIGHT_TOP, [-18.0, 18.0]),
                };
                let alpha = (((tp.toast_opacity.clamp(25, 100) as f32) / 100.0) * 255.0).round() as u8;
                let bg_rgb = parse_hex_color_opt(&tp.toast_bg_color)
                    .unwrap_or([sidebar_bg.r(), sidebar_bg.g(), sidebar_bg.b()]);
                let bg_fill = Color32::from_rgba_unmultiplied(bg_rgb[0], bg_rgb[1], bg_rgb[2], alpha);
                let toast_accent = parse_hex_color_opt(&tp.toast_accent_color)
                    .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
                    .unwrap_or(accent);
                let toast_fg = parse_hex_color_opt(&tp.toast_text_color)
                    .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
                    .unwrap_or_else(|| contrast_text_for(bg_rgb));
                let (radius, stroke_w, margin) = match tp.toast_style.as_str() {
                    "minimal" => (20u8, 1.0f32, Margin::symmetric(14, 7)),
                    "bordered" => (12u8, 1.8f32, Margin::symmetric(14, 10)),
                    "solid" => (8u8, 1.2f32, Margin::symmetric(14, 10)),
                    _ => (12u8, 1.0f32, Margin::symmetric(14, 10)),
                };
                egui::Area::new(egui::Id::new("rc_toast"))
                    .anchor(anchor, offset)
                    .order(egui::Order::Tooltip)
                    .show(ctx, |ui| {
                        Frame::new()
                            .fill(bg_fill)
                            .stroke(Stroke::new(stroke_w, toast_accent))
                            .corner_radius(CornerRadius::same(radius))
                            .inner_margin(margin)
                            .show(ui, |ui| {
                                ui.label(RichText::new(msg).size(12.5).strong().color(toast_fg));
                            });
                    });
            }
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([760.0, 500.0])
            .with_title("RemoteConnect")
            .with_visible(!start_in_background),
        ..Default::default()
    };

    let _ = eframe::run_native(
        "RemoteConnect",
        options,
        Box::new(move |_cc| Ok(Box::new(NativeRemoteApp::new(cfg)))),
    );
}

#[cfg(not(target_os = "windows"))]
pub fn run_native_fallback(_cfg: crate::AppConfig, _start_in_background: bool) {}
