use crate::config::{save_config_to, AppConfig, PanelSide};
use crate::protocol::{
    build_brightness_packet, build_draw_bw_packet, calibration_char_grid, Grid, EMPTY_GRID,
    FRAMEWORK_PID, FRAMEWORK_VID, SERIAL_BAUD_RATE,
};
use crossbeam_channel::Sender;
use serialport::{SerialPort, SerialPortType};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Notification sent from the controller when serial I/O fails so the recovery loop can reconnect.
#[derive(Debug, Clone, Copy)]
pub enum ControllerAlert {
    SerialDisconnected,
}

#[derive(Debug, Clone)]
pub struct ControllerSnapshot {
    pub connected_count: usize,
    pub single_port_name: Option<String>,
    pub left_port: Option<String>,
    pub right_port: Option<String>,
    pub is_suspended: bool,
    pub is_reconnecting: bool,
    pub recovery_note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PreviewBuffer {
    pub left_grid: Grid,
    pub right_grid: Grid,
    pub brightness: f32,
}

impl Default for PreviewBuffer {
    fn default() -> Self {
        Self {
            left_grid: EMPTY_GRID,
            right_grid: EMPTY_GRID,
            brightness: 0.5,
        }
    }
}

struct OpenPort {
    name: String,
    port: Box<dyn SerialPort>,
}

struct SerialState {
    left: Option<OpenPort>,
    right: Option<OpenPort>,
    left_label: Option<String>,
    right_label: Option<String>,
    swapped: bool,
    expected_hardware_count: usize,
    recovery_note: Option<String>,
}

pub struct LedMatrixController {
    state: Mutex<SerialState>,
    preview: Mutex<PreviewBuffer>,
    config: Arc<Mutex<AppConfig>>,
    config_path: PathBuf,
    flashing: AtomicBool,
    suspended: AtomicBool,
    reconnecting: AtomicBool,
    alert_tx: Mutex<Option<Sender<ControllerAlert>>>,
}

impl LedMatrixController {
    pub fn new(config: Arc<Mutex<AppConfig>>, config_path: PathBuf) -> Self {
        let initial_brightness = config
            .lock()
            .map(|c| c.brightness as f32 / 255.0)
            .unwrap_or(0.5);

        Self {
            state: Mutex::new(SerialState {
                left: None,
                right: None,
                left_label: None,
                right_label: None,
                swapped: false,
                expected_hardware_count: 0,
                recovery_note: None,
            }),
            preview: Mutex::new(PreviewBuffer {
                left_grid: EMPTY_GRID,
                right_grid: EMPTY_GRID,
                brightness: initial_brightness,
            }),
            config,
            config_path,
            flashing: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            reconnecting: AtomicBool::new(false),
            alert_tx: Mutex::new(None),
        }
    }

    pub fn set_alert_sender(&self, tx: Sender<ControllerAlert>) {
        if let Ok(mut guard) = self.alert_tx.lock() {
            *guard = Some(tx);
        }
    }

    fn notify_disconnect(&self) {
        if let Ok(guard) = self.alert_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.try_send(ControllerAlert::SerialDisconnected);
            }
        }
    }

    pub fn set_reconnecting(&self, active: bool, note: Option<String>) {
        self.reconnecting.store(active, Ordering::SeqCst);
        if let Ok(mut st) = self.state.lock() {
            st.recovery_note = note;
        }
    }

    pub fn expected_hardware_count(&self) -> usize {
        self.state
            .lock()
            .map(|s| s.expected_hardware_count)
            .unwrap_or(0)
    }

    pub fn connected_count(&self) -> usize {
        self.state
            .lock()
            .map(|s| usize::from(s.left.is_some()) + usize::from(s.right.is_some()))
            .unwrap_or(0)
    }

    pub fn snapshot(&self) -> ControllerSnapshot {
        let st = self.state.lock().expect("serial state lock poisoned");
        let connected_count = usize::from(st.left.is_some()) + usize::from(st.right.is_some());
        let single_port_name = if connected_count == 1 {
            st.left
                .as_ref()
                .or(st.right.as_ref())
                .map(|p| p.name.clone())
        } else {
            None
        };
        ControllerSnapshot {
            connected_count,
            single_port_name,
            left_port: st.left_label.clone(),
            right_port: st.right_label.clone(),
            is_suspended: self.suspended.load(Ordering::SeqCst),
            is_reconnecting: self.reconnecting.load(Ordering::SeqCst),
            recovery_note: st.recovery_note.clone(),
        }
    }

    pub fn preview_snapshot(&self) -> PreviewBuffer {
        self.preview
            .lock()
            .map(|p| p.clone())
            .unwrap_or_default()
    }

    /// Scan system COM/serial ports and return devices matching Framework LED Matrix (VID 0x32AC, PID 0x0020).
    pub fn find_devices() -> Vec<String> {
        let mut devices = Vec::new();
        match serialport::available_ports() {
            Ok(ports) => {
                for port in ports {
                    if let SerialPortType::UsbPort(usb) = port.port_type {
                        if usb.vid == FRAMEWORK_VID && usb.pid == FRAMEWORK_PID {
                            devices.push(port.port_name);
                        }
                    }
                }
            }
            Err(err) => {
                log::warn!("Failed to enumerate serial ports: {err}");
            }
        }
        devices.sort();
        devices
    }

    /// Connect (or reconnect) all detected Framework LED Matrix modules synchronously.
    /// Returns the number of physical modules successfully opened.
    pub fn connect_sync(&self) -> usize {
        let detected = Self::find_devices();
        log::info!("Detected Framework LED Matrix serial ports: {detected:?}");

        let mut opened: Vec<OpenPort> = Vec::new();
        {
            // Release any previously held handles before reopening so Windows releases the COM ports.
            let mut st = self.state.lock().expect("serial state lock poisoned");
            st.left = None;
            st.right = None;
        }

        for port_name in detected {
            match serialport::new(&port_name, SERIAL_BAUD_RATE)
                .timeout(Duration::from_millis(500))
                .open()
            {
                Ok(mut port) => {
                    // Assert DTR/RTS as some USB CDC microcontrollers expect DTR high on Windows.
                    let _ = port.write_data_terminal_ready(true);
                    let _ = port.write_request_to_send(true);
                    log::info!("Successfully connected to serial port {port_name}");
                    opened.push(OpenPort {
                        name: port_name,
                        port,
                    });
                }
                Err(err) => {
                    log::warn!("Unable to open serial port {port_name}: {err}");
                }
            }
        }

        let mut st = self.state.lock().expect("serial state lock poisoned");
        let count = self.apply_mappings_locked(&mut st, opened);
        if count > 0 {
            st.expected_hardware_count = st.expected_hardware_count.max(count);
        }
        count
    }

    fn apply_mappings_locked(&self, st: &mut SerialState, mut opened: Vec<OpenPort>) -> usize {
        let (saved_left, saved_right) = {
            let cfg = self.config.lock().expect("config lock poisoned");
            (cfg.left_port.clone(), cfg.right_port.clone())
        };

        if opened.is_empty() {
            // Emulator fallback with virtual labels (compatible with Python app behavior)
            let left_virt = saved_left.unwrap_or_else(|| "COM3 (Left)".to_string());
            let right_virt = saved_right.unwrap_or_else(|| "COM4 (Right)".to_string());
            st.left = None;
            st.right = None;
            st.left_label = Some(left_virt.clone());
            st.right_label = Some(right_virt.clone());
            log::info!(
                "Emulator virtual panel mapping -> Left: {left_virt}, Right: {right_virt}"
            );
            return 0;
        }

        st.left = None;
        st.right = None;
        st.left_label = None;
        st.right_label = None;

        // 1. Match saved Left port
        if let Some(ref target) = saved_left {
            if let Some(idx) = opened.iter().position(|p| &p.name == target) {
                let p = opened.remove(idx);
                st.left_label = Some(p.name.clone());
                st.left = Some(p);
            }
        }

        // 2. Match saved Right port
        if let Some(ref target) = saved_right {
            if let Some(idx) = opened.iter().position(|p| &p.name == target) {
                let p = opened.remove(idx);
                st.right_label = Some(p.name.clone());
                st.right = Some(p);
            }
        }

        // 3. Assign any remaining unassigned ports
        for p in opened {
            if st.left.is_none() {
                st.left_label = Some(p.name.clone());
                st.left = Some(p);
            } else if st.right.is_none() {
                st.right_label = Some(p.name.clone());
                st.right = Some(p);
            }
        }

        log::info!(
            "Final panel mapping -> Left: {:?}, Right: {:?}",
            st.left_label,
            st.right_label
        );

        self.persist_ports(st.left_label.clone(), st.right_label.clone());
        usize::from(st.left.is_some()) + usize::from(st.right.is_some())
    }

    fn persist_ports(&self, left: Option<String>, right: Option<String>) {
        if let Ok(mut cfg) = self.config.lock() {
            cfg.left_port = left;
            cfg.right_port = right;
            save_config_to(&self.config_path, &cfg);
        }
    }

    pub fn swap_ports(&self) {
        let mut guard = self.state.lock().expect("serial state lock poisoned");
        let st = &mut *guard;
        std::mem::swap(&mut st.left, &mut st.right);
        std::mem::swap(&mut st.left_label, &mut st.right_label);
        st.swapped = !st.swapped;
        log::info!(
            "Swapped panel mapping -> Left: {:?}, Right: {:?} (swapped={})",
            st.left_label,
            st.right_label,
            st.swapped
        );
        self.persist_ports(st.left_label.clone(), st.right_label.clone());
    }

    pub fn set_single_port_side(&self, port_name: &str, target_side: PanelSide) {
        let mut st = self.state.lock().expect("serial state lock poisoned");
        let existing = st
            .left
            .take()
            .filter(|p| p.name == port_name)
            .or_else(|| st.right.take().filter(|p| p.name == port_name));

        match target_side {
            PanelSide::Left => {
                st.left = existing;
                st.right = None;
                st.left_label = Some(port_name.to_string());
                st.right_label = None;
            }
            PanelSide::Right => {
                st.right = existing;
                st.left = None;
                st.right_label = Some(port_name.to_string());
                st.left_label = None;
            }
        }
        log::info!("Set single panel mapping -> {port_name} set to {}", target_side.as_str());
        self.persist_ports(st.left_label.clone(), st.right_label.clone());
    }

    pub fn reset_port_mapping_to_defaults(&self) {
        {
            if let Ok(mut cfg) = self.config.lock() {
                cfg.left_port = None;
                cfg.right_port = None;
                save_config_to(&self.config_path, &cfg);
            }
        }
        {
            let mut st = self.state.lock().expect("serial state lock poisoned");
            st.swapped = false;
            let mut opened = Vec::new();
            if let Some(p) = st.left.take() {
                opened.push(p);
            }
            if let Some(p) = st.right.take() {
                opened.push(p);
            }
            opened.sort_by(|a, b| a.name.cmp(&b.name));
            self.apply_mappings_locked(&mut st, opened);
        }
    }

    /// Gracefully blank LEDs and release COM port handles before Windows enters Sleep / Standby / Hibernate.
    pub fn prepare_for_suspend(&self) {
        log::info!("Preparing LED Matrix controller for system suspend/standby...");
        self.suspended.store(true, Ordering::SeqCst);

        let clear_pkt = build_draw_bw_packet(&EMPTY_GRID);
        let mut st = self.state.lock().expect("serial state lock poisoned");
        let current_count = usize::from(st.left.is_some()) + usize::from(st.right.is_some());
        if current_count > 0 {
            st.expected_hardware_count = st.expected_hardware_count.max(current_count);
        }

        if let Some(ref mut p) = st.left {
            let _ = p.port.write_all(&clear_pkt);
            let _ = p.port.flush();
        }
        if let Some(ref mut p) = st.right {
            let _ = p.port.write_all(&clear_pkt);
            let _ = p.port.flush();
        }

        // Explicitly close COM port handles so Windows USB stack suspends cleanly without zombie handles.
        st.left = None;
        st.right = None;
        st.recovery_note = Some("System sleeping (panels paused)".to_string());

        if let Ok(mut preview) = self.preview.lock() {
            preview.left_grid = EMPTY_GRID;
            preview.right_grid = EMPTY_GRID;
        }
    }

    pub fn mark_resumed(&self) {
        self.suspended.store(false, Ordering::SeqCst);
    }

    pub fn set_brightness(&self, level: u8) {
        if let Ok(mut preview) = self.preview.lock() {
            preview.brightness = level as f32 / 255.0;
        }

        if self.suspended.load(Ordering::SeqCst) {
            return;
        }

        let pkt = build_brightness_packet(level);
        let mut disconnected = false;
        {
            let mut st = self.state.lock().expect("serial state lock poisoned");
            if let Some(ref mut p) = st.left {
                if let Err(err) = p.port.write_all(&pkt).and_then(|_| p.port.flush()) {
                    log::warn!("Failed to set brightness on left port {}: {err}", p.name);
                    st.left = None;
                    disconnected = true;
                }
            }
            if let Some(ref mut p) = st.right {
                if let Err(err) = p.port.write_all(&pkt).and_then(|_| p.port.flush()) {
                    log::warn!("Failed to set brightness on right port {}: {err}", p.name);
                    st.right = None;
                    disconnected = true;
                }
            }
        }
        if disconnected {
            self.notify_disconnect();
        }
    }

    pub fn draw_dual_frame(&self, left_grid: &Grid, right_grid: &Grid) {
        if self.flashing.load(Ordering::SeqCst) || self.suspended.load(Ordering::SeqCst) {
            return;
        }

        let mut disconnected = false;
        let swapped;
        {
            let mut st = self.state.lock().expect("serial state lock poisoned");
            swapped = st.swapped;

            if let Some(ref mut p) = st.left {
                let pkt = build_draw_bw_packet(left_grid);
                if let Err(err) = p.port.write_all(&pkt) {
                    log::warn!("Left serial write failed ({}): {err}", p.name);
                    st.left = None;
                    disconnected = true;
                }
            }
            if let Some(ref mut p) = st.right {
                let pkt = build_draw_bw_packet(right_grid);
                if let Err(err) = p.port.write_all(&pkt) {
                    log::warn!("Right serial write failed ({}): {err}", p.name);
                    st.right = None;
                    disconnected = true;
                }
            }
        }

        if let Ok(mut preview) = self.preview.lock() {
            if swapped {
                preview.left_grid = *right_grid;
                preview.right_grid = *left_grid;
            } else {
                preview.left_grid = *left_grid;
                preview.right_grid = *right_grid;
            }
        }

        if disconnected {
            self.notify_disconnect();
        }
    }

    pub fn draw_binary_frame(&self, grid: &Grid) {
        self.draw_dual_frame(grid, grid);
    }

    pub fn clear_all(&self) {
        self.draw_binary_frame(&EMPTY_GRID);
    }

    /// Flash 'L' or 'R' 4 times asynchronously to identify the physical Left/Right panel.
    pub fn flash_panel(self: &Arc<Self>, side: PanelSide) {
        if self
            .flashing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let controller = Arc::clone(self);
        thread::spawn(move || {
            let ch = match side {
                PanelSide::Left => 'L',
                PanelSide::Right => 'R',
            };
            let char_grid = calibration_char_grid(ch);
            let pkt_on = build_draw_bw_packet(&char_grid);
            let pkt_off = build_draw_bw_packet(&EMPTY_GRID);

            log::info!("Starting {} panel flash alignment test...", side.as_str());

            for _ in 0..4 {
                if controller.suspended.load(Ordering::SeqCst) {
                    break;
                }
                controller.write_side_packet(side, &pkt_on);
                controller.update_side_preview(side, &char_grid);
                thread::sleep(Duration::from_millis(300));

                if controller.suspended.load(Ordering::SeqCst) {
                    break;
                }
                controller.write_side_packet(side, &pkt_off);
                controller.update_side_preview(side, &EMPTY_GRID);
                thread::sleep(Duration::from_millis(200));
            }

            controller.flashing.store(false, Ordering::SeqCst);
            log::info!("Finished {} panel flash alignment test.", side.as_str());
        });
    }

    fn write_side_packet(&self, side: PanelSide, packet: &[u8]) {
        let mut st = self.state.lock().expect("serial state lock poisoned");
        let port_opt = match side {
            PanelSide::Left => st.left.as_mut(),
            PanelSide::Right => st.right.as_mut(),
        };
        if let Some(p) = port_opt {
            if let Err(err) = p.port.write_all(packet).and_then(|_| p.port.flush()) {
                log::warn!("Flash write failed on {} ({}): {err}", side.as_str(), p.name);
            }
        }
    }

    fn update_side_preview(&self, side: PanelSide, grid: &Grid) {
        if let Ok(mut preview) = self.preview.lock() {
            match side {
                PanelSide::Left => preview.left_grid = *grid,
                PanelSide::Right => preview.right_grid = *grid,
            }
        }
    }

    pub fn close(&self) {
        let mut st = self.state.lock().expect("serial state lock poisoned");
        if let Some(p) = st.left.take() {
            log::info!("Closing left serial port: {}", p.name);
        }
        if let Some(p) = st.right.take() {
            log::info!("Closing right serial port: {}", p.name);
        }
    }
}
