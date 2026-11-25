use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Generate the 64x64 RGBA glowing LED matrix ring icon (matching `create_glowing_icon` in Python).
/// Used for both the Windows system tray icon and the application window icon.
pub fn create_glowing_icon_rgba() -> (Vec<u8>, u32, u32) {
    const SIZE: u32 = 64;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    let set_px = |buf: &mut [u8], x: u32, y: u32, r: u8, g: u8, b: u8, a: u8| {
        if x < SIZE && y < SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = a;
        }
    };

    let center = 31.5f32;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();

            // White outer ring (radius 24..28)
            if (24.0..=28.0).contains(&dist) {
                set_px(&mut rgba, x, y, 255, 255, 255, 255);
            }
        }
    }

    // 3x3 Cyan glowing dots in the center
    for gy in -1..=1 {
        for gx in -1..=1 {
            let cx = 31.5 + (gx as f32) * 12.0;
            let cy = 31.5 + (gy as f32) * 12.0;
            for y in 0..SIZE {
                for x in 0..SIZE {
                    let dx = x as f32 - cx;
                    let dy = y as f32 - cy;
                    if dx * dx + dy * dy <= 16.0 {
                        set_px(&mut rgba, x, y, 0, 220, 255, 255);
                    }
                }
            }
        }
    }

    (rgba, SIZE, SIZE)
}

/// Shared UI signals triggered from the system tray thread.
pub struct TrayUiBridge {
    pub show_window: AtomicBool,
    pub exit_requested: AtomicBool,
    pub shutdown_started: AtomicBool,
    pub sync_tray_checks: AtomicBool,
}

impl TrayUiBridge {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            show_window: AtomicBool::new(false),
            exit_requested: AtomicBool::new(false),
            shutdown_started: AtomicBool::new(false),
            sync_tray_checks: AtomicBool::new(false),
        })
    }
}

#[cfg(windows)]
mod win_tray {
    use super::{create_glowing_icon_rgba, TrayUiBridge};
    use crate::config::OperationMode;
    use crate::engine::AnimationEngine;
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;
    use tray_icon::menu::{
        CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
    };
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, PostMessageW, SetForegroundWindow, ShowWindowAsync, SW_RESTORE, SW_SHOW,
        SW_SHOWNOACTIVATE, WM_CLOSE, WM_PAINT,
    };

    const BRIGHTNESS_PRESETS: [(&str, u8); 5] = [
        ("10%", 25),
        ("25%", 64),
        ("50%", 128),
        ("75%", 192),
        ("100%", 255),
    ];

    pub struct SystemTray {
        _tray_icon: TrayIcon,
        mode_items: Vec<(OperationMode, CheckMenuItem)>,
        brightness_items: Vec<(u8, CheckMenuItem)>,
    }

    impl SystemTray {
        /// Must be created on the main UI thread (where winit/eframe pumps Win32 messages).
        pub fn new(
            engine: Arc<AnimationEngine>,
            bridge: Arc<TrayUiBridge>,
            egui_ctx: egui::Context,
            main_hwnd: isize,
        ) -> Result<Self, String> {
            let snap = engine.snapshot();

            let menu = Menu::new();
            let show_item = MenuItem::new("Show Control Panel", true, None);
            let show_id = show_item.id().clone();

            // Mode submenu
            let mode_submenu = Submenu::new("Select Mode", true);
            let mut mode_items = Vec::new();
            let mut mode_id_map: Vec<(MenuId, OperationMode)> = Vec::new();
            for mode in OperationMode::ALL {
                let checked = snap.config.mode == mode;
                let item = CheckMenuItem::new(mode.tray_name(), true, checked, None);
                mode_id_map.push((item.id().clone(), mode));
                let _ = mode_submenu.append(&item);
                mode_items.push((mode, item));
            }

            // Brightness submenu
            let brightness_submenu = Submenu::new("Brightness", true);
            let mut brightness_items = Vec::new();
            let mut brightness_id_map: Vec<(MenuId, u8)> = Vec::new();
            for (label, val) in BRIGHTNESS_PRESETS {
                let checked = snap.config.brightness == val;
                let item = CheckMenuItem::new(label, true, checked, None);
                brightness_id_map.push((item.id().clone(), val));
                let _ = brightness_submenu.append(&item);
                brightness_items.push((val, item));
            }

            let rescan_hw_item = MenuItem::new("Rescan and Reconnect", true, None);
            let rescan_hw_id = rescan_hw_item.id().clone();

            let rescan_audio_item = MenuItem::new("Rescan Audio Devices", true, None);
            let rescan_audio_id = rescan_audio_item.id().clone();

            let swap_item = MenuItem::new("Swap Left/Right Panels", true, None);
            let swap_id = swap_item.id().clone();

            let exit_item = MenuItem::new("Exit", true, None);
            let exit_id = exit_item.id().clone();

            let _ = menu.append(&show_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&mode_submenu);
            let _ = menu.append(&brightness_submenu);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&rescan_hw_item);
            let _ = menu.append(&rescan_audio_item);
            let _ = menu.append(&swap_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&exit_item);

            let (rgba, w, h) = create_glowing_icon_rgba();
            let icon = Icon::from_rgba(rgba, w, h).map_err(|e| format!("Tray icon error: {e}"))?;

            let tray_icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Framework 16 LED Matrix Controller")
                .with_icon(icon)
                .build()
                .map_err(|e| format!("Failed to create tray icon: {e}"))?;

            // Spawn background listener for tray menu & click events so tray actions work
            // instantaneously even when the main window is hidden.
            let menu_rx = MenuEvent::receiver().clone();
            let icon_rx = TrayIconEvent::receiver().clone();

            thread::Builder::new()
                .name("tray-event-listener".into())
                .spawn(move || {
                    loop {
                        crossbeam_channel::select! {
                            recv(menu_rx) -> ev => {
                                let Ok(ev) = ev else { break; };
                                let id = ev.id;
                                if id == show_id {
                                    request_show_window(main_hwnd, &bridge, &egui_ctx);
                                } else if id == rescan_hw_id {
                                    engine.rescan_hardware_async();
                                    egui_ctx.request_repaint();
                                } else if id == rescan_audio_id {
                                    engine.rescan_audio_devices();
                                    egui_ctx.request_repaint();
                                } else if id == swap_id {
                                    engine.controller().swap_ports();
                                    egui_ctx.request_repaint();
                                } else if id == exit_id {
                                    request_exit_app(main_hwnd, &bridge, &egui_ctx);
                                    break;
                                } else if let Some((_, mode)) = mode_id_map.iter().find(|(mid, _)| *mid == id) {
                                    engine.set_mode(*mode);
                                    bridge.sync_tray_checks.store(true, Ordering::SeqCst);
                                    wake_hidden_window(main_hwnd, &egui_ctx);
                                } else if let Some((_, bval)) = brightness_id_map.iter().find(|(bid, _)| *bid == id) {
                                    engine.set_brightness(*bval);
                                    bridge.sync_tray_checks.store(true, Ordering::SeqCst);
                                    wake_hidden_window(main_hwnd, &egui_ctx);
                                }
                            }
                            recv(icon_rx) -> ev => {
                                let Ok(ev) = ev else { break; };
                                match ev {
                                    TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
                                    | TrayIconEvent::Click {
                                        button: MouseButton::Left,
                                        button_state: MouseButtonState::Up,
                                        ..
                                    } => {
                                        request_show_window(main_hwnd, &bridge, &egui_ctx);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                })
                .ok();

            Ok(Self {
                _tray_icon: tray_icon,
                mode_items,
                brightness_items,
            })
        }

        pub fn sync_checks(&self, mode: OperationMode, brightness: u8) {
            for (m, item) in &self.mode_items {
                item.set_checked(*m == mode);
            }
            for (val, item) in &self.brightness_items {
                item.set_checked(*val == brightness);
            }
        }
    }

    /// Wake the main eframe/winit window so `App::update()` runs even when the
    /// window is hidden (`SW_HIDE`). On Windows, `RedrawWindow` (used by winit's
    /// `request_redraw`) does not deliver synthesized `WM_PAINT` to hidden windows,
    /// whereas posting `WM_PAINT` directly to the HWND's message queue does.
    pub fn wake_hidden_window(main_hwnd: isize, ctx: &egui::Context) {
        if main_hwnd != 0 {
            unsafe {
                let hwnd = HWND(main_hwnd as *mut c_void);
                let _ = PostMessageW(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            }
        }
        ctx.request_repaint();
    }

    fn request_show_window(main_hwnd: isize, bridge: &TrayUiBridge, ctx: &egui::Context) {
        bridge.show_window.store(true, Ordering::SeqCst);
        if main_hwnd != 0 {
            unsafe {
                let hwnd = HWND(main_hwnd as *mut c_void);
                // ShowWindowAsync directly un-hides/restores the Win32 HWND so winit
                // immediately receives WM_SIZE/WM_PAINT and wakes eframe::App::update().
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindowAsync(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
                let _ = PostMessageW(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            }
        }
        ctx.request_repaint();
    }

    fn request_exit_app(main_hwnd: isize, bridge: &TrayUiBridge, ctx: &egui::Context) {
        bridge.exit_requested.store(true, Ordering::SeqCst);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        if main_hwnd != 0 {
            unsafe {
                let hwnd = HWND(main_hwnd as *mut c_void);
                // Post WM_CLOSE so eframe/winit immediately records ViewportEvent::Close,
                // then post WM_PAINT so App::update() runs even while hidden (SW_HIDE)
                // to drop SystemTray (Shell_NotifyIconW NIM_DELETE) and exit cleanly.
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                let _ = PostMessageW(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            }
        }
        ctx.request_repaint();

        // Fallback safety net: if the UI thread hasn't entered shutdown within 300ms,
        // briefly show without activation and re-post WM_CLOSE so eframe is guaranteed
        // to run update(), drop the tray icon on the main thread, and exit cleanly.
        for _ in 0..30 {
            if bridge.shutdown_started.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }

        if !bridge.shutdown_started.load(Ordering::SeqCst) && main_hwnd != 0 {
            unsafe {
                let hwnd = HWND(main_hwnd as *mut c_void);
                let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                let _ = PostMessageW(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        }
    }
}

#[cfg(not(windows))]
mod stub_tray {
    use super::TrayUiBridge;
    use crate::config::OperationMode;
    use crate::engine::AnimationEngine;
    use std::sync::Arc;

    pub struct SystemTray;

    impl SystemTray {
        pub fn new(
            _engine: Arc<AnimationEngine>,
            _bridge: Arc<TrayUiBridge>,
            _egui_ctx: egui::Context,
            _main_hwnd: isize,
        ) -> Result<Self, String> {
            Ok(Self)
        }

        pub fn sync_checks(&self, _mode: OperationMode, _brightness: u8) {}
    }

    pub fn wake_hidden_window(_main_hwnd: isize, ctx: &egui::Context) {
        ctx.request_repaint();
    }
}

#[cfg(windows)]
pub use win_tray::{wake_hidden_window, SystemTray};
#[cfg(not(windows))]
pub use stub_tray::{wake_hidden_window, SystemTray};
