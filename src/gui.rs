use crate::config::{MirrorType, OperationMode, PanelSide};
use crate::controller::ControllerSnapshot;
use crate::engine::{AnimationEngine, EngineSnapshot};
use crate::protocol::{Grid, MATRIX_HEIGHT, MATRIX_WIDTH};
use crate::tray::{SystemTray, TrayUiBridge};
use egui::{Color32, CornerRadius, Frame, Margin, Pos2, RichText, Sense, Stroke, StrokeKind, Vec2};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

// Dark mode palette matching led_controller_app.py
const BG_ROOT: Color32 = Color32::from_rgb(0x12, 0x12, 0x14);
const BG_CARD: Color32 = Color32::from_rgb(0x1C, 0x1C, 0x1E);
const BG_CANVAS: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0B);
const BG_BTN: Color32 = Color32::from_rgb(0x2C, 0x2C, 0x2E);
const BG_BTN_ALT: Color32 = Color32::from_rgb(0x3A, 0x3A, 0x3C);
const SEP_COLOR: Color32 = Color32::from_rgb(0x2C, 0x2C, 0x2E);

const TEXT_WHITE: Color32 = Color32::WHITE;
const TEXT_MUTED: Color32 = Color32::from_rgb(0x8E, 0x8E, 0x93);
const TEXT_DIM: Color32 = Color32::from_rgb(0x63, 0x63, 0x66);

const ACCENT_CYAN: Color32 = Color32::from_rgb(0x00, 0xD2, 0xFF);
const ACCENT_AMBER: Color32 = Color32::from_rgb(0xFF, 0x9F, 0x0A);
const ACCENT_GREEN: Color32 = Color32::from_rgb(0x30, 0xD1, 0x58);
const ACCENT_PURPLE: Color32 = Color32::from_rgb(0x58, 0x56, 0xD6);
const ACCENT_RED: Color32 = Color32::from_rgb(0xFF, 0x45, 0x3A);
const ACCENT_RED_BTN: Color32 = Color32::from_rgb(0x8E, 0x2A, 0x2A);
const ACCENT_BLUE: Color32 = Color32::from_rgb(0x0A, 0x84, 0xFF);

const LED_OFF_FILL: Color32 = Color32::from_rgb(0x1F, 0x1F, 0x1F);
const LED_OFF_OUTLINE: Color32 = Color32::from_rgb(0x2F, 0x2F, 0x2F);

pub struct LedMatrixApp {
    engine: Arc<AnimationEngine>,
    tray: Option<SystemTray>,
    bridge: Arc<TrayUiBridge>,
    show_reset_confirm: bool,
    start_minimized_pending: bool,
    window_hidden_to_tray: bool,
    #[cfg(windows)]
    pending_restore: bool,
    last_synced_mode: Option<OperationMode>,
    last_synced_brightness: Option<u8>,
}

fn extract_main_hwnd(_cc: &eframe::CreationContext<'_>) -> isize {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        _cc.window_handle()
            .ok()
            .and_then(|wh| match wh.as_raw() {
                RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
                _ => None,
            })
            .unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

impl LedMatrixApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        engine: Arc<AnimationEngine>,
        start_minimized: bool,
    ) -> Self {
        apply_dark_theme(&cc.egui_ctx);

        let main_hwnd = extract_main_hwnd(cc);
        let bridge = TrayUiBridge::new();
        let tray = match SystemTray::new(
            Arc::clone(&engine),
            Arc::clone(&bridge),
            cc.egui_ctx.clone(),
            main_hwnd,
        ) {
            Ok(t) => Some(t),
            Err(err) => {
                log::warn!("System tray could not be initialized: {err}");
                None
            }
        };

        Self {
            engine,
            tray,
            bridge,
            show_reset_confirm: false,
            start_minimized_pending: start_minimized,
            window_hidden_to_tray: false,
            #[cfg(windows)]
            pending_restore: false,
            last_synced_mode: None,
            last_synced_brightness: None,
        }
    }

    fn shutdown_and_close(&mut self, ctx: &egui::Context) {
        self.bridge.shutdown_started.store(true, Ordering::SeqCst);
        // Drop SystemTray immediately on the main UI thread so Windows removes
        // the tray icon via Shell_NotifyIconW(NIM_DELETE) without leaving ghosts.
        self.tray.take();
        self.engine.stop();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

fn apply_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_ROOT;
    visuals.window_fill = BG_CARD;
    visuals.extreme_bg_color = BG_CANVAS;
    visuals.widgets.inactive.bg_fill = BG_BTN;
    visuals.widgets.hovered.bg_fill = BG_BTN_ALT;
    visuals.widgets.active.bg_fill = ACCENT_CYAN;
    visuals.selection.bg_fill = ACCENT_CYAN;
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
}

impl eframe::App for LedMatrixApp {
    /// Runs before `ui()` when visible, and also runs via logic-only pass (without
    /// egui layout or OpenGL swap) when the window is hidden in the system tray and
    /// woken by an event. Never schedules a periodic repaint here so the event loop
    /// stays in `ControlFlow::Wait` (0% CPU) while hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Handle deferred --minimized / --tray startup
        if self.start_minimized_pending {
            self.start_minimized_pending = false;
            #[cfg(windows)]
            {
                self.window_hidden_to_tray = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }

        // Handle exit requested from system tray
        if self.bridge.exit_requested.load(Ordering::SeqCst) {
            self.shutdown_and_close(ctx);
            return;
        }

        // Handle show window requested from system tray
        if self.bridge.show_window.swap(false, Ordering::SeqCst) {
            self.window_hidden_to_tray = false;
            #[cfg(windows)]
            {
                self.pending_restore = true;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // Minimize-to-tray interception on Windows (matches Tkinter `<Unmap>` -> `withdraw()`)
        #[cfg(windows)]
        {
            let is_minimized = ctx.input(|i| i.viewport().minimized == Some(true));
            if self.pending_restore {
                // Wait until the window finishes un-minimizing before re-arming
                // minimize-to-tray so restoring from tray cannot immediately re-hide it.
                if !is_minimized {
                    self.pending_restore = false;
                }
            } else if !self.window_hidden_to_tray && is_minimized {
                self.window_hidden_to_tray = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }

        // Clean shutdown when user clicks window X button
        if ctx.input(|i| i.viewport().close_requested()) {
            self.bridge.shutdown_started.store(true, Ordering::SeqCst);
            self.tray.take();
            self.engine.stop();
            return;
        }

        // Keep tray menu checkmarks synchronized with current mode & brightness
        let eng_snap = self.engine.snapshot();
        let force_sync = self.bridge.sync_tray_checks.swap(false, Ordering::SeqCst);
        if force_sync
            || self.last_synced_mode != Some(eng_snap.config.mode)
            || self.last_synced_brightness != Some(eng_snap.config.brightness)
        {
            self.last_synced_mode = Some(eng_snap.config.mode);
            self.last_synced_brightness = Some(eng_snap.config.brightness);
            if let Some(ref tray) = self.tray {
                tray.sync_checks(eng_snap.config.mode, eng_snap.config.brightness);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.window_hidden_to_tray || self.bridge.exit_requested.load(Ordering::SeqCst) {
            return;
        }

        let ctx = ui.ctx().clone();
        let eng_snap = self.engine.snapshot();
        let ctrl_snap = self.engine.controller().snapshot();

        // Schedule repaint only while visible: 30 FPS when preview is live, 5 FPS when paused.
        if eng_snap.config.preview_paused {
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        let root_frame = Frame::new().fill(BG_ROOT).inner_margin(Margin::same(14));
        egui::CentralPanel::default()
            .frame(root_frame)
            .show(ui, |ui| {
                ui.columns(3, |cols| {
                    // Column 0: Dual Matrix Live Preview + Status & Calibration + Audio Device
                    self.render_left_column(&mut cols[0], &eng_snap, &ctrl_snap);

                    // Column 1: Title, Mode Selector, Sleep Auto-Recovery badge, Global Brightness
                    self.render_middle_column(&mut cols[1], &eng_snap);

                    // Column 2: Dynamic Mode Parameters + System Control
                    self.render_right_column(&mut cols[2], &ctx, &eng_snap);
                });
            });

        // Reset Confirmation Modal Dialog
        if self.show_reset_confirm {
            egui::Window::new("Confirm Reset")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(&ctx, |ui| {
                    ui.label(
                        "Are you sure you want to restore all settings and port mappings to defaults?",
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Yes, Reset").color(TEXT_WHITE))
                                    .fill(ACCENT_RED_BTN),
                            )
                            .clicked()
                        {
                            self.engine.reset_to_defaults();
                            self.show_reset_confirm = false;
                        }
                        if ui.button("Cancel").clicked() {
                            self.show_reset_confirm = false;
                        }
                    });
                });
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.bridge.shutdown_started.store(true, Ordering::SeqCst);
        self.tray.take();
        self.engine.stop();
    }
}

impl LedMatrixApp {
    fn render_left_column(
        &mut self,
        ui: &mut egui::Ui,
        eng: &EngineSnapshot,
        ctrl: &ControllerSnapshot,
    ) {
        let preview = self.engine.controller().preview_snapshot();

        let (left_title, right_title) = panel_titles(ctrl);

        // 1. Dual 9x34 LED preview canvases side-by-side
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                ui.add_space(28.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(left_title).size(11.5).strong().color(TEXT_MUTED));
                    ui.add_space(4.0);
                    draw_matrix_canvas(
                        ui,
                        &preview.left_grid,
                        preview.brightness,
                        eng.config.preview_paused,
                    );
                });
                ui.add_space(18.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(right_title).size(11.5).strong().color(TEXT_MUTED));
                    ui.add_space(4.0);
                    draw_matrix_canvas(
                        ui,
                        &preview.right_grid,
                        preview.brightness,
                        eng.config.preview_paused,
                    );
                });
            });
        });

        ui.add_space(8.0);

        // 2. Pause Panel Preview checkbox
        let mut paused = eng.config.preview_paused;
        if ui
            .checkbox(
                &mut paused,
                RichText::new("Pause Panel Preview (Save System Resources)")
                    .size(12.0)
                    .strong()
                    .color(ACCENT_AMBER),
            )
            .changed()
        {
            self.engine.set_preview_paused(paused);
        }

        ui.add_space(8.0);

        // 3. Unified Device Status & Calibration Card
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());

            ui.horizontal(|ui| {
                let (dot_color, status_text) = if ctrl.is_suspended {
                    (ACCENT_CYAN, "System Sleeping (Paused)".to_string())
                } else if ctrl.is_reconnecting {
                    (
                        ACCENT_CYAN,
                        ctrl.recovery_note
                            .clone()
                            .unwrap_or_else(|| "Reconnecting...".to_string()),
                    )
                } else if ctrl.connected_count > 0 {
                    (
                        ACCENT_GREEN,
                        format!("Connected {} Module(s) (Physical)", ctrl.connected_count),
                    )
                } else {
                    (
                        ACCENT_AMBER,
                        "Emulator Mode (No Hardware)".to_string(),
                    )
                };

                ui.label(RichText::new("●").size(14.0).color(dot_color));
                ui.label(RichText::new(status_text).size(12.0).strong().color(TEXT_WHITE));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Rescan").size(11.0).strong().color(TEXT_WHITE))
                                .fill(BG_BTN_ALT),
                        )
                        .clicked()
                    {
                        self.engine.rescan_hardware_async();
                    }
                });
            });

            ui.add_space(6.0);
            draw_separator(ui);
            ui.add_space(6.0);

            ui.label(
                RichText::new("Left & Right Panel Alignment & Calibration")
                    .size(11.5)
                    .strong()
                    .color(TEXT_MUTED),
            );
            ui.add_space(6.0);

            if full_width_button(ui, "⚡ Flash Test Left Panel", ACCENT_AMBER, Color32::BLACK, 32.0)
                .clicked()
            {
                self.engine.controller().flash_panel(PanelSide::Left);
            }
            ui.add_space(4.0);
            if full_width_button(ui, "⚡ Flash Test Right Panel", ACCENT_CYAN, Color32::BLACK, 32.0)
                .clicked()
            {
                self.engine.controller().flash_panel(PanelSide::Right);
            }
            ui.add_space(6.0);

            if ctrl.connected_count == 1 {
                if let Some(ref port_name) = ctrl.single_port_name {
                    let is_left = ctrl.left_port.as_deref() == Some(port_name.as_str());
                    let target = if is_left {
                        PanelSide::Right
                    } else {
                        PanelSide::Left
                    };
                    if full_width_button(
                        ui,
                        "Change Alignment (Set to Left/Right Panel)",
                        ACCENT_PURPLE,
                        TEXT_WHITE,
                        30.0,
                    )
                    .clicked()
                    {
                        self.engine
                            .controller()
                            .set_single_port_side(port_name, target);
                    }
                }
            } else if full_width_button(
                ui,
                "⇄ Swap Left/Right Panels",
                ACCENT_PURPLE,
                TEXT_WHITE,
                30.0,
            )
            .clicked()
            {
                self.engine.controller().swap_ports();
            }
        });

        // 4. Audio Input Device card (only shown in audio modes)
        if eng.config.mode.is_audio_mode() {
            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("Audio Input Device (WASAPI Loopback):")
                        .size(11.5)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(3.0);

                let dev_name = &eng.active_audio_device_name;
                let dev_color = if matches!(
                    dev_name.as_str(),
                    "Not Active" | "No Device Detected" | "Scanning..."
                ) {
                    ACCENT_AMBER
                } else {
                    ACCENT_CYAN
                };
                ui.label(
                    RichText::new(format!("🔊 {dev_name}"))
                        .size(12.0)
                        .strong()
                        .color(dev_color),
                );
                ui.add_space(6.0);
                if full_width_button(ui, "🔄 Rescan Audio Devices", BG_BTN_ALT, TEXT_WHITE, 30.0)
                    .clicked()
                {
                    self.engine.rescan_audio_devices();
                }
            });
        }
    }

    fn render_middle_column(&mut self, ui: &mut egui::Ui, eng: &EngineSnapshot) {
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(ui.available_height() - 4.0);

            ui.label(
                RichText::new("Framework 16 LED Matrix")
                    .size(16.0)
                    .strong()
                    .color(TEXT_WHITE),
            );
            ui.label(
                RichText::new("Framework Laptop 16 LED Matrix Sync (Rust)")
                    .size(11.0)
                    .color(TEXT_MUTED),
            );
            ui.add_space(14.0);

            ui.label(
                RichText::new("Select Operation Mode")
                    .size(13.0)
                    .strong()
                    .color(TEXT_MUTED),
            );
            ui.add_space(6.0);

            for mode in OperationMode::ALL {
                let is_active = eng.config.mode == mode;
                let (bg, fg) = if is_active {
                    (ACCENT_CYAN, Color32::BLACK)
                } else {
                    (BG_BTN, TEXT_WHITE)
                };
                if full_width_button(ui, mode.display_name(), bg, fg, 36.0).clicked() {
                    self.engine.set_mode(mode);
                }
                ui.add_space(5.0);
            }

            ui.add_space(12.0);
            Frame::new()
                .fill(BG_ROOT)
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new("🛡 Sleep / Standby Auto-Recovery Active")
                            .size(11.5)
                            .strong()
                            .color(ACCENT_GREEN),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(
                            "Automatically clears panels on sleep/Modern Standby and reconnects serial, brightness, audio, and monitor on wake.",
                        )
                        .size(10.5)
                        .color(TEXT_MUTED),
                    );
                });

            // Push Global Brightness to the bottom of the middle column
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.add_space(4.0);
                let mut pct = ((eng.config.brightness as f32 * 100.0 / 255.0).round() as i32)
                    .clamp(5, 100);
                let slider = egui::Slider::new(&mut pct, 5..=100)
                    .step_by(5.0)
                    .show_value(false);
                if ui.add_sized([ui.available_width(), 22.0], slider).changed() {
                    let raw = ((pct as f32 * 255.0 / 100.0) as u16).min(255) as u8;
                    self.engine.set_brightness(raw);
                }
                ui.label(
                    RichText::new(format!(
                        "Global Brightness: {}% ({})",
                        pct, eng.config.brightness
                    ))
                    .size(12.0)
                    .strong()
                    .color(TEXT_MUTED),
                );
            });
        });
    }

    fn render_right_column(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        eng: &EngineSnapshot,
    ) {
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(ui.available_height() - 4.0);

            ui.label(
                RichText::new("Mode Configuration")
                    .size(13.0)
                    .strong()
                    .color(TEXT_MUTED),
            );
            ui.add_space(8.0);

            let mode = eng.config.mode;
            if !mode.has_extra_params() {
                ui.label(
                    RichText::new("No extra parameters for this mode")
                        .size(12.0)
                        .italics()
                        .color(TEXT_DIM),
                );
            }

            // Twinkling Stars parameters
            if mode == OperationMode::TwinklingStars {
                let mut pct = (eng.config.star_density * 100.0).round() as i32;
                ui.label(
                    RichText::new(format!("Star Density: {pct}%"))
                        .size(12.0)
                        .strong()
                        .color(TEXT_MUTED),
                );
                if ui
                    .add_sized(
                        [ui.available_width(), 22.0],
                        egui::Slider::new(&mut pct, 5..=20)
                            .step_by(5.0)
                            .show_value(false),
                    )
                    .changed()
                {
                    self.engine.set_star_density(pct as f32 / 100.0);
                }
            }

            // Audio mode parameters (Classic Spectrum & Mirror Wave)
            if mode.is_audio_mode() {
                let mut gate_pct = (eng.config.noise_gate * 100.0).round() as i32;
                ui.label(
                    RichText::new(format!("Noise Gate: {gate_pct}%"))
                        .size(12.0)
                        .strong()
                        .color(TEXT_MUTED),
                );
                if ui
                    .add_sized(
                        [ui.available_width(), 22.0],
                        egui::Slider::new(&mut gate_pct, 0..=30)
                            .step_by(1.0)
                            .show_value(false),
                    )
                    .changed()
                {
                    self.engine.set_noise_gate(gate_pct as f32 / 100.0);
                }

                ui.add_space(8.0);

                let mut agc = eng.config.auto_gain_enabled;
                if ui
                    .checkbox(
                        &mut agc,
                        RichText::new("Auto Gain Control (AGC)").strong().color(TEXT_WHITE),
                    )
                    .changed()
                {
                    self.engine.set_auto_gain_enabled(agc);
                }

                let gain_label = if agc {
                    "Audio Gain: Auto (AGC)".to_string()
                } else {
                    format!("Audio Gain: {:.1}x", eng.config.manual_waveform_gain)
                };
                ui.label(RichText::new(gain_label).size(12.0).strong().color(TEXT_MUTED));

                let mut gain = eng.config.manual_waveform_gain;
                ui.add_enabled_ui(!agc, |ui| {
                    if ui
                        .add_sized(
                            [ui.available_width(), 22.0],
                            egui::Slider::new(&mut gain, 0.1..=4.0)
                                .step_by(0.1)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.engine.set_manual_waveform_gain(gain);
                    }
                });

                ui.add_space(8.0);

                if mode == OperationMode::HorizontalWaveform {
                    ui.label(
                        RichText::new("Mirror Wave Alignment:")
                            .size(12.0)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    let mut mirror = eng.config.waveform_mirror_type;
                    if ui
                        .radio_value(&mut mirror, MirrorType::Center, "Center Mirror")
                        .changed()
                    {
                        self.engine.set_waveform_mirror_type(mirror);
                    }
                    if ui
                        .radio_value(&mut mirror, MirrorType::Edges, "Edge Mirror")
                        .changed()
                    {
                        self.engine.set_waveform_mirror_type(mirror);
                    }
                    ui.add_space(6.0);
                }

                if mode == OperationMode::VerticalSpectrum {
                    ui.label(
                        RichText::new("Spectrum Flip Settings:")
                            .size(12.0)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    let mut peaks = eng.config.show_spectrum_peaks;
                    if ui
                        .checkbox(
                            &mut peaks,
                            RichText::new("Show Floating Peaks").strong().color(TEXT_WHITE),
                        )
                        .changed()
                    {
                        self.engine.set_show_spectrum_peaks(peaks);
                    }

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("[ Left Panel ]")
                            .size(11.5)
                            .strong()
                            .color(ACCENT_AMBER),
                    );
                    ui.horizontal(|ui| {
                        let mut lv = eng.config.left_flip_v;
                        if ui.checkbox(&mut lv, "Vertical Flip").changed() {
                            self.engine.set_flip_v(PanelSide::Left, lv);
                        }
                        let mut lh = eng.config.left_flip_h;
                        if ui.checkbox(&mut lh, "Horizontal Flip").changed() {
                            self.engine.set_flip_h(PanelSide::Left, lh);
                        }
                    });

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("[ Right Panel ]")
                            .size(11.5)
                            .strong()
                            .color(ACCENT_CYAN),
                    );
                    ui.horizontal(|ui| {
                        let mut rv = eng.config.right_flip_v;
                        if ui.checkbox(&mut rv, "Vertical Flip").changed() {
                            self.engine.set_flip_v(PanelSide::Right, rv);
                        }
                        let mut rh = eng.config.right_flip_h;
                        if ui.checkbox(&mut rh, "Horizontal Flip").changed() {
                            self.engine.set_flip_h(PanelSide::Right, rh);
                        }
                    });
                    ui.add_space(6.0);
                }

                let mut stereo = eng.config.stereo_separation;
                if ui
                    .checkbox(
                        &mut stereo,
                        RichText::new("Stereo Separation").strong().color(TEXT_WHITE),
                    )
                    .changed()
                {
                    self.engine.set_stereo_separation(stereo);
                }
            }

            // System Status Monitor parameters & dashboard
            if mode == OperationMode::SystemStatus {
                ui.label(
                    RichText::new("Hardware Realtime Monitor:")
                        .size(12.0)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(4.0);

                let mut peaks = eng.config.show_spectrum_peaks;
                if ui
                    .checkbox(
                        &mut peaks,
                        RichText::new("Show Floating Peaks").strong().color(TEXT_WHITE),
                    )
                    .changed()
                {
                    self.engine.set_show_spectrum_peaks(peaks);
                }

                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("CPU Usage (C): {:.1}%", eng.metrics.cpu_percent))
                        .size(12.5)
                        .strong()
                        .color(ACCENT_RED),
                );
                ui.label(
                    RichText::new(format!("GPU Usage (G): {:.1}%", eng.metrics.gpu_percent))
                        .size(12.5)
                        .strong()
                        .color(ACCENT_AMBER),
                );
                ui.label(
                    RichText::new(format!("RAM Usage (R): {:.1}%", eng.metrics.ram_percent))
                        .size(12.5)
                        .strong()
                        .color(ACCENT_GREEN),
                );
                ui.label(
                    RichText::new(format!(
                        "Disk Active Time (D): {:.1}%",
                        eng.metrics.disk_percent
                    ))
                    .size(12.5)
                    .strong()
                    .color(ACCENT_BLUE),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "* GPU Load: Native Windows PDH max across all 3D engines (supports iGPU + RX 7700S dGPU).",
                    )
                    .size(10.5)
                    .color(TEXT_DIM),
                );
            }

            // Bottom-docked System Control actions
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.add_space(2.0);
                if full_width_button(ui, "Exit Application", ACCENT_RED_BTN, TEXT_WHITE, 32.0)
                    .clicked()
                {
                    self.shutdown_and_close(ctx);
                }
                ui.add_space(5.0);
                if full_width_button(ui, "🗑 Reset Settings", BG_BTN_ALT, ACCENT_RED, 32.0)
                    .clicked()
                {
                    self.show_reset_confirm = true;
                }
                ui.add_space(5.0);
                if full_width_button(ui, "Clear Panel (Off)", BG_BTN, TEXT_WHITE, 32.0).clicked() {
                    self.engine.controller().clear_all();
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new("System Control")
                        .size(13.0)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(4.0);
                draw_separator(ui);
            });
        });
    }
}

fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
}

fn draw_separator(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, SEP_COLOR);
}

fn full_width_button(
    ui: &mut egui::Ui,
    text: &str,
    bg: Color32,
    fg: Color32,
    height: f32,
) -> egui::Response {
    ui.add_sized(
        [ui.available_width(), height],
        egui::Button::new(RichText::new(text).size(12.5).strong().color(fg))
            .fill(bg)
            .corner_radius(CornerRadius::same(4)),
    )
}

fn panel_titles(ctrl: &ControllerSnapshot) -> (String, String) {
    match ctrl.connected_count {
        0 => (
            "Left Panel (Emulator)".to_string(),
            "Right Panel (Emulator)".to_string(),
        ),
        1 => {
            if let Some(ref lp) = ctrl.left_port {
                (
                    format!("Left Panel ({lp})"),
                    "Right Panel (Disconnected)".to_string(),
                )
            } else if let Some(ref rp) = ctrl.right_port {
                (
                    "Left Panel (Disconnected)".to_string(),
                    format!("Right Panel ({rp})"),
                )
            } else {
                ("Left Panel".to_string(), "Right Panel".to_string())
            }
        }
        _ => (
            format!(
                "Left Panel ({})",
                ctrl.left_port.as_deref().unwrap_or("?")
            ),
            format!(
                "Right Panel ({})",
                ctrl.right_port.as_deref().unwrap_or("?")
            ),
        ),
    }
}

fn draw_matrix_canvas(ui: &mut egui::Ui, grid: &Grid, brightness: f32, paused: bool) {
    let spacing = 6.0f32;
    let radius = 2.0f32;
    let pad = 6.0f32;
    let width = (MATRIX_WIDTH as f32) * spacing + pad * 2.0;
    let height = (MATRIX_HEIGHT as f32) * spacing + pad * 2.0;

    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter();

    painter.rect(
        rect,
        CornerRadius::same(4),
        BG_CANVAS,
        Stroke::new(1.0_f32, SEP_COLOR),
        StrokeKind::Middle,
    );

    let glow = (255.0 * brightness.clamp(0.0, 1.0)) as u8;
    let active_color = if glow > 10 {
        Color32::from_rgb(glow, glow, glow)
    } else {
        LED_OFF_FILL
    };

    for (y, row) in grid.iter().enumerate() {
        for (x, &on) in row.iter().enumerate() {
            let cx = rect.min.x + pad + (y as f32) * spacing + spacing * 0.5;
            let cy = rect.min.y + pad + (x as f32) * spacing + spacing * 0.5;
            let center = Pos2::new(cx, cy);

            if !paused && on {
                painter.circle_filled(center, radius, active_color);
            } else {
                painter.circle(
                    center,
                    radius,
                    LED_OFF_FILL,
                    Stroke::new(0.6_f32, LED_OFF_OUTLINE),
                );
            }
        }
    }
}
