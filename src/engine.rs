use crate::audio::AudioCaptureManager;
use crate::config::{save_config_to, AppConfig, MirrorType, OperationMode, PanelSide};
use crate::controller::{ControllerAlert, LedMatrixController};
use crate::power::PowerEvent;
use crate::protocol::{
    apply_flips, status_letter_pixels, Grid, EMPTY_GRID, FULL_GRID, MATRIX_HEIGHT, MATRIX_WIDTH,
};
use crate::sysmon::{SystemMetrics, SystemMonitor};
use crossbeam_channel::Receiver;
use rand::Rng;
use rustfft::{num_complex::Complex, FftPlanner};
use std::collections::HashSet;
use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const AUDIO_CHUNK_FRAMES: usize = 512;

#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub config: AppConfig,
    pub active_audio_device_name: String,
    pub metrics: SystemMetrics,
}

struct RuntimeState {
    // AGC state
    waveform_gain: f32,
    recent_max_amp: f32,

    // Stars state
    left_stars: HashSet<(usize, usize)>,
    right_stars: HashSet<(usize, usize)>,

    // Horizontal waveform smooth buffers
    left_horiz_smooth: [f32; MATRIX_WIDTH],
    right_horiz_smooth: [f32; MATRIX_WIDTH],

    // Vertical spectrum smooth & peaks
    left_spec_smooth: [f32; MATRIX_WIDTH],
    right_spec_smooth: [f32; MATRIX_WIDTH],
    left_spec_peaks: [f32; MATRIX_WIDTH],
    right_spec_peaks: [f32; MATRIX_WIDTH],
    left_spec_hold: [u32; MATRIX_WIDTH],
    right_spec_hold: [u32; MATRIX_WIDTH],

    // System monitor raw, smooth, peaks
    metrics: SystemMetrics,
    sys_cpu_smooth: f32,
    sys_gpu_smooth: f32,
    sys_ram_smooth: f32,
    sys_disk_smooth: f32,
    sys_cpu_peak: f32,
    sys_gpu_peak: f32,
    sys_ram_peak: f32,
    sys_disk_peak: f32,
    sys_cpu_hold: u32,
    sys_gpu_hold: u32,
    sys_ram_hold: u32,
    sys_disk_hold: u32,
}

impl RuntimeState {
    fn new(initial_gain: f32) -> Self {
        Self {
            waveform_gain: initial_gain,
            recent_max_amp: 0.1,
            left_stars: HashSet::new(),
            right_stars: HashSet::new(),
            left_horiz_smooth: [0.0; MATRIX_WIDTH],
            right_horiz_smooth: [0.0; MATRIX_WIDTH],
            left_spec_smooth: [0.0; MATRIX_WIDTH],
            right_spec_smooth: [0.0; MATRIX_WIDTH],
            left_spec_peaks: [0.0; MATRIX_WIDTH],
            right_spec_peaks: [0.0; MATRIX_WIDTH],
            left_spec_hold: [0; MATRIX_WIDTH],
            right_spec_hold: [0; MATRIX_WIDTH],
            metrics: SystemMetrics::default(),
            sys_cpu_smooth: 0.0,
            sys_gpu_smooth: 0.0,
            sys_ram_smooth: 0.0,
            sys_disk_smooth: 0.0,
            sys_cpu_peak: 0.0,
            sys_gpu_peak: 0.0,
            sys_ram_peak: 0.0,
            sys_disk_peak: 0.0,
            sys_cpu_hold: 0,
            sys_gpu_hold: 0,
            sys_ram_hold: 0,
            sys_disk_hold: 0,
        }
    }
}

pub struct AnimationEngine {
    controller: Arc<LedMatrixController>,
    config: Arc<Mutex<AppConfig>>,
    config_path: PathBuf,
    runtime: Mutex<RuntimeState>,
    audio: Arc<AudioCaptureManager>,

    running: AtomicBool,
    suspended: AtomicBool,
    recovery_gen: AtomicU64,
    pdh_reset_needed: AtomicBool,

    sysmon_wake: (Mutex<bool>, Condvar),
    anim_thread: Mutex<Option<JoinHandle<()>>>,
    sysmon_thread: Mutex<Option<JoinHandle<()>>>,
    event_thread: Mutex<Option<JoinHandle<()>>>,
}

impl AnimationEngine {
    pub fn new(
        controller: Arc<LedMatrixController>,
        config: Arc<Mutex<AppConfig>>,
        config_path: PathBuf,
    ) -> Arc<Self> {
        let initial_gain = {
            let cfg = config.lock().expect("config lock poisoned");
            if cfg.auto_gain_enabled {
                1.0
            } else {
                cfg.manual_waveform_gain
            }
        };

        Arc::new(Self {
            controller,
            config,
            config_path,
            runtime: Mutex::new(RuntimeState::new(initial_gain)),
            audio: Arc::new(AudioCaptureManager::new()),
            running: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            recovery_gen: AtomicU64::new(0),
            pdh_reset_needed: AtomicBool::new(false),
            sysmon_wake: (Mutex::new(false), Condvar::new()),
            anim_thread: Mutex::new(None),
            sysmon_thread: Mutex::new(None),
            event_thread: Mutex::new(None),
        })
    }

    pub fn controller(&self) -> &Arc<LedMatrixController> {
        &self.controller
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let config = self.config.lock().expect("config lock poisoned").clone();
        let metrics = self
            .runtime
            .lock()
            .map(|r| r.metrics)
            .unwrap_or_default();
        EngineSnapshot {
            config,
            active_audio_device_name: self.audio.active_device_name(),
            metrics,
        }
    }

    pub fn start(
        self: &Arc<Self>,
        power_rx: Receiver<PowerEvent>,
        alert_rx: Receiver<ControllerAlert>,
    ) {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        // Initial hardware connection (async so UI opens immediately)
        self.trigger_reconnect_async("Initial startup", Duration::from_millis(0), false);

        // 1. Animation loop thread
        {
            let engine = Arc::clone(self);
            let h = thread::Builder::new()
                .name("led-anim-loop".into())
                .spawn(move || engine.animation_loop())
                .expect("failed to spawn animation loop");
            *self.anim_thread.lock().unwrap() = Some(h);
        }

        // 2. System hardware monitor thread
        {
            let engine = Arc::clone(self);
            let h = thread::Builder::new()
                .name("sys-monitor-loop".into())
                .spawn(move || engine.system_monitor_loop())
                .expect("failed to spawn system monitor loop");
            *self.sysmon_thread.lock().unwrap() = Some(h);
        }

        // 3. Power & Device Recovery coordinator thread
        {
            let engine = Arc::clone(self);
            let h = thread::Builder::new()
                .name("power-recovery-coord".into())
                .spawn(move || engine.power_event_loop(power_rx, alert_rx))
                .expect("failed to spawn power coordinator");
            *self.event_thread.lock().unwrap() = Some(h);
        }
    }

    pub fn stop(&self) {
        if !self.running.swap(false, Ordering::SeqCst) {
            return;
        }
        self.recovery_gen.fetch_add(1, Ordering::SeqCst);
        self.wake_sysmon();
        self.audio.stop();

        if let Some(h) = self.anim_thread.lock().unwrap().take() {
            let _ = h.join();
        }
        if let Some(h) = self.sysmon_thread.lock().unwrap().take() {
            let _ = h.join();
        }
        // Clear panels & close serial ports gracefully on exit
        self.controller.clear_all();
        self.controller.close();
    }

    fn wake_sysmon(&self) {
        let (lock, cvar) = &self.sysmon_wake;
        if let Ok(mut flag) = lock.lock() {
            *flag = true;
            cvar.notify_all();
        }
    }

    fn save_config(&self) {
        if let Ok(cfg) = self.config.lock() {
            save_config_to(&self.config_path, &cfg);
        }
    }

    // =========================================================================
    // Public Settings Setters (called by GUI and System Tray)
    // =========================================================================

    pub fn set_mode(&self, mode: OperationMode) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            if cfg.mode == mode {
                return;
            }
            cfg.mode = mode;
        }
        log::info!("Mode switched to: {mode:?}");
        self.controller.clear_all();

        match mode {
            OperationMode::AllOn => self.send_all_on(),
            OperationMode::SystemStatus => {
                // Seed smooth bars quickly so display jumps right to real CPU/RAM
                let mut mon = SystemMonitor::new();
                let (cpu, ram) = mon.sample_cpu_and_ram();
                if let Ok(mut rt) = self.runtime.lock() {
                    if cpu > 0.0 {
                        rt.metrics.cpu_percent = cpu;
                    }
                    rt.metrics.ram_percent = ram;
                    rt.sys_cpu_smooth = rt.metrics.cpu_percent;
                    rt.sys_gpu_smooth = if rt.metrics.gpu_percent > 0.0 {
                        rt.metrics.gpu_percent
                    } else {
                        10.0
                    };
                    rt.sys_ram_smooth = rt.metrics.ram_percent;
                    rt.sys_disk_smooth = if rt.metrics.disk_percent > 0.0 {
                        rt.metrics.disk_percent
                    } else {
                        5.0
                    };
                    rt.sys_cpu_peak = rt.sys_cpu_smooth;
                    rt.sys_gpu_peak = rt.sys_gpu_smooth;
                    rt.sys_ram_peak = rt.sys_ram_smooth;
                    rt.sys_disk_peak = rt.sys_disk_smooth;
                }
                self.wake_sysmon();
            }
            _ => {}
        }

        self.save_config();
    }

    pub fn set_brightness(&self, brightness: u8) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.brightness = brightness;
        }
        self.controller.set_brightness(brightness);
        log::info!("Brightness set to: {brightness}");
        self.save_config();
    }

    pub fn set_star_density(&self, density: f32) {
        let clamped = density.clamp(0.05, 0.20);
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.star_density = clamped;
        }
        self.save_config();
    }

    pub fn set_noise_gate(&self, noise_gate: f32) {
        let clamped = noise_gate.clamp(0.0, 0.30);
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.noise_gate = clamped;
        }
        self.save_config();
    }

    pub fn set_manual_waveform_gain(&self, gain: f32) {
        let clamped = gain.clamp(0.1, 4.0);
        let auto_enabled = {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.manual_waveform_gain = clamped;
            cfg.auto_gain_enabled
        };
        if !auto_enabled {
            if let Ok(mut rt) = self.runtime.lock() {
                rt.waveform_gain = clamped;
            }
        }
        self.save_config();
    }

    pub fn set_auto_gain_enabled(&self, enabled: bool) {
        let manual = {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.auto_gain_enabled = enabled;
            cfg.manual_waveform_gain
        };
        if !enabled {
            if let Ok(mut rt) = self.runtime.lock() {
                rt.waveform_gain = manual;
            }
        }
        self.save_config();
    }

    pub fn set_waveform_mirror_type(&self, mirror_type: MirrorType) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.waveform_mirror_type = mirror_type;
        }
        self.save_config();
    }

    pub fn set_flip_v(&self, side: PanelSide, enabled: bool) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            match side {
                PanelSide::Left => cfg.left_flip_v = enabled,
                PanelSide::Right => cfg.right_flip_v = enabled,
            }
        }
        self.save_config();
    }

    pub fn set_flip_h(&self, side: PanelSide, enabled: bool) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            match side {
                PanelSide::Left => cfg.left_flip_h = enabled,
                PanelSide::Right => cfg.right_flip_h = enabled,
            }
        }
        self.save_config();
    }

    pub fn set_stereo_separation(&self, enabled: bool) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.stereo_separation = enabled;
        }
        self.save_config();
    }

    pub fn set_show_spectrum_peaks(&self, enabled: bool) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.show_spectrum_peaks = enabled;
        }
        self.save_config();
    }

    pub fn set_preview_paused(&self, paused: bool) {
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            cfg.preview_paused = paused;
        }
        self.save_config();
    }

    pub fn rescan_audio_devices(&self) {
        log::info!("Rescanning audio devices...");
        let mode = self.config.lock().expect("config lock poisoned").mode;
        if mode.is_audio_mode() {
            if self.audio.has_active_stream() {
                self.audio.trigger_rescan();
            } else {
                self.audio.start();
                self.audio.trigger_rescan();
            }
        } else {
            self.audio.stop();
        }
    }

    pub fn rescan_hardware_async(self: &Arc<Self>) {
        self.trigger_reconnect_async("Manual rescan", Duration::from_millis(0), false);
    }

    pub fn reset_to_defaults(&self) {
        log::info!("Restoring all configuration settings to defaults...");
        let defaults = AppConfig::default();
        {
            let mut cfg = self.config.lock().expect("config lock poisoned");
            *cfg = defaults.clone();
        }
        if let Ok(mut rt) = self.runtime.lock() {
            rt.waveform_gain = defaults.manual_waveform_gain;
        }
        self.controller.reset_port_mapping_to_defaults();
        self.save_config();

        self.controller.clear_all();
        self.controller.set_brightness(defaults.brightness);
        if defaults.mode == OperationMode::AllOn {
            self.send_all_on();
        }
    }

    pub fn send_all_on(&self) {
        self.controller.draw_binary_frame(&FULL_GRID);
    }

    /// Re-apply brightness, mode output, audio stream, and PDH counters after connect/resume.
    fn restore_state_after_connect(&self) {
        let (mode, brightness) = {
            let cfg = self.config.lock().expect("config lock poisoned");
            (cfg.mode, cfg.brightness)
        };

        self.controller.set_brightness(brightness);

        match mode {
            OperationMode::AllOn => self.send_all_on(),
            OperationMode::Off => self.controller.clear_all(),
            OperationMode::SystemStatus => {
                self.pdh_reset_needed.store(true, Ordering::SeqCst);
                self.wake_sysmon();
            }
            OperationMode::VerticalSpectrum | OperationMode::HorizontalWaveform => {
                self.audio.start();
                self.audio.trigger_rescan();
            }
            OperationMode::TwinklingStars => {}
        }
    }

    // =========================================================================
    // Sleep / Modern Standby / Hibernate & Hot-Plug Auto-Recovery
    // =========================================================================

    fn handle_suspend(&self) {
        if self.suspended.swap(true, Ordering::SeqCst) {
            return;
        }
        // Cancel any in-flight reconnect loop
        self.recovery_gen.fetch_add(1, Ordering::SeqCst);
        self.controller.set_reconnecting(false, None);

        // Stop WASAPI capture cleanly before Windows suspends AudioSrv
        self.audio.stop();

        // Blank LEDs & close COM port handles cleanly
        self.controller.prepare_for_suspend();
    }

    fn handle_resume(self: &Arc<Self>, reason: &'static str, initial_delay: Duration) {
        let was_suspended = self.suspended.swap(false, Ordering::SeqCst);
        self.controller.mark_resumed();
        self.pdh_reset_needed.store(true, Ordering::SeqCst);

        log::info!(
            "Triggering post-wake recovery ({reason}, was_suspended={was_suspended})..."
        );
        self.trigger_reconnect_async(reason, initial_delay, true);
    }

    fn trigger_reconnect_async(
        self: &Arc<Self>,
        reason: &'static str,
        initial_delay: Duration,
        with_retries: bool,
    ) {
        let my_gen = self.recovery_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let engine = Arc::clone(self);

        thread::Builder::new()
            .name("led-reconnect".into())
            .spawn(move || {
                engine
                    .controller
                    .set_reconnecting(true, Some(format!("Reconnecting ({reason})...")));

                if !initial_delay.is_zero() {
                    if !engine.sleep_interruptible(initial_delay, my_gen) {
                        return;
                    }
                }

                // Backoff schedule tailored for USB CDC re-enumeration after Modern Standby / Hibernate
                let schedule: &[Duration] = if with_retries {
                    &[
                        Duration::from_millis(0),
                        Duration::from_millis(1000),
                        Duration::from_millis(1500),
                        Duration::from_millis(2000),
                        Duration::from_millis(3000),
                        Duration::from_millis(3000),
                        Duration::from_millis(5000),
                        Duration::from_millis(5000),
                    ]
                } else {
                    &[Duration::from_millis(0)]
                };

                let expected = engine.controller.expected_hardware_count();
                let target_count = expected.max(1);

                for (attempt, delay) in schedule.iter().enumerate() {
                    if !delay.is_zero() && !engine.sleep_interruptible(*delay, my_gen) {
                        return;
                    }
                    if !engine.running.load(Ordering::SeqCst)
                        || engine.suspended.load(Ordering::SeqCst)
                        || engine.recovery_gen.load(Ordering::SeqCst) != my_gen
                    {
                        return;
                    }

                    let connected = engine.controller.connect_sync();
                    if connected > 0 {
                        engine.restore_state_after_connect();
                    }

                    // If we recovered all previously known panels (or no hardware was ever connected), finish!
                    if connected >= target_count || (expected == 0 && attempt >= 1) {
                        if connected == 0 {
                            // Still refresh audio/sysmon on resume even in Emulator mode
                            engine.restore_state_after_connect();
                        }
                        engine.controller.set_reconnecting(false, None);
                        log::info!(
                            "Recovery ({reason}) completed: {connected} panel(s) connected."
                        );
                        return;
                    }

                    log::info!(
                        "Recovery ({reason}) attempt {} found {connected}/{target_count} panel(s); retrying...",
                        attempt + 1
                    );
                }

                // Finalize even if partial/zero after backoff window
                engine.restore_state_after_connect();
                engine.controller.set_reconnecting(false, None);
                log::info!("Recovery ({reason}) finished backoff retries.");
            })
            .ok();
    }

    fn sleep_interruptible(&self, total: Duration, expected_gen: u64) -> bool {
        let step = Duration::from_millis(100);
        let mut elapsed = Duration::ZERO;
        while elapsed < total {
            if !self.running.load(Ordering::SeqCst)
                || self.suspended.load(Ordering::SeqCst)
                || self.recovery_gen.load(Ordering::SeqCst) != expected_gen
            {
                return false;
            }
            let wait = step.min(total - elapsed);
            thread::sleep(wait);
            elapsed += wait;
        }
        true
    }

    fn power_event_loop(
        self: Arc<Self>,
        power_rx: Receiver<PowerEvent>,
        alert_rx: Receiver<ControllerAlert>,
    ) {
        while self.running.load(Ordering::SeqCst) {
            crossbeam_channel::select! {
                recv(power_rx) -> msg => {
                    match msg {
                        Ok(PowerEvent::Suspend) => {
                            self.handle_suspend();
                        }
                        Ok(PowerEvent::Resume) => {
                            // Wait 1.2s after wake so USB hub & CDC serial drivers re-enumerate cleanly
                            self.handle_resume("System wake", Duration::from_millis(1200));
                        }
                        Ok(PowerEvent::ComPortArrived) => {
                            if !self.suspended.load(Ordering::SeqCst) {
                                // Only trigger if fewer than 2 panels are currently connected
                                if self.controller.connected_count() < 2 {
                                    self.trigger_reconnect_async(
                                        "USB COM arrived",
                                        Duration::from_millis(600),
                                        true,
                                    );
                                }
                            }
                        }
                        Ok(PowerEvent::ComPortRemoved) => {
                            if !self.suspended.load(Ordering::SeqCst) {
                                log::info!("COM port removal detected; will verify connection on next write/arrival.");
                            }
                        }
                        Err(_) => break,
                    }
                }
                recv(alert_rx) -> msg => {
                    match msg {
                        Ok(ControllerAlert::SerialDisconnected) => {
                            if !self.suspended.load(Ordering::SeqCst) {
                                log::warn!("Serial I/O error detected; scheduling auto-reconnect...");
                                self.trigger_reconnect_async(
                                    "Serial I/O error",
                                    Duration::from_millis(800),
                                    true,
                                );
                            }
                        }
                        Err(_) => break,
                    }
                }
                default(Duration::from_millis(500)) => {}
            }
        }
    }

    // =========================================================================
    // Background Hardware Monitor Thread
    // =========================================================================

    fn system_monitor_loop(&self) {
        let mut monitor = SystemMonitor::new();
        while self.running.load(Ordering::SeqCst) {
            if self.pdh_reset_needed.swap(false, Ordering::SeqCst) {
                monitor.reset_counters();
            }

            let mode = self.config.lock().expect("config lock poisoned").mode;
            if mode == OperationMode::SystemStatus && !self.suspended.load(Ordering::SeqCst) {
                let metrics = monitor.sample_all();
                if let Ok(mut rt) = self.runtime.lock() {
                    rt.metrics = metrics;
                }
            }

            let (lock, cvar) = &self.sysmon_wake;
            if let Ok(mut woken) = lock.lock() {
                if !*woken {
                    let (guard, _) = cvar
                        .wait_timeout(woken, Duration::from_millis(1500))
                        .unwrap();
                    woken = guard;
                }
                *woken = false;
            }
        }
    }

    // =========================================================================
    // Main Animation & Keep-Alive Thread
    // =========================================================================

    fn animation_loop(self: Arc<Self>) {
        let mut last_keep_alive = Instant::now() - Duration::from_secs(60);
        let mut last_mode: Option<OperationMode> = None;
        let mut last_wall = SystemTime::now();
        let mut last_bg_retry = Instant::now();

        let mut fft_planner = FftPlanner::<f32>::new();
        let fft = fft_planner.plan_fft_forward(AUDIO_CHUNK_FRAMES);
        let hanning = precompute_hanning(AUDIO_CHUNK_FRAMES);
        let bin_edges = precompute_log_bin_edges(AUDIO_CHUNK_FRAMES / 2 + 1);

        while self.running.load(Ordering::SeqCst) {
            // Belt-and-suspenders fallback: detect wall-clock jump > 6s (e.g. unnotified Modern Standby)
            let now_wall = SystemTime::now();
            if let Ok(delta) = now_wall.duration_since(last_wall) {
                if delta > Duration::from_secs(6) && !self.suspended.load(Ordering::SeqCst) {
                    log::info!(
                        "Detected {:.1}s clock jump (standby/sleep fallback); triggering auto-recovery...",
                        delta.as_secs_f32()
                    );
                    self.handle_resume("Clock-jump wake", Duration::from_millis(1200));
                }
            }
            last_wall = now_wall;

            if self.suspended.load(Ordering::SeqCst) {
                last_mode = None;
                thread::sleep(Duration::from_millis(150));
                continue;
            }

            // Periodic safety-net reconnect if known physical hardware is still missing
            let expected = self.controller.expected_hardware_count();
            if expected > 0
                && self.controller.connected_count() < expected
                && !self.controller.snapshot().is_reconnecting
                && last_bg_retry.elapsed() > Duration::from_secs(10)
            {
                last_bg_retry = Instant::now();
                self.trigger_reconnect_async("Periodic check", Duration::from_millis(0), false);
            }

            let cfg = self.config.lock().expect("config lock poisoned").clone();
            let current_mode = cfg.mode;

            // Manage audio capture lifecycle on mode transitions
            if last_mode != Some(current_mode) {
                let was_audio = last_mode.map(|m| m.is_audio_mode()).unwrap_or(false);
                let is_audio = current_mode.is_audio_mode();
                if was_audio && !is_audio {
                    self.audio.stop();
                } else if !was_audio && is_audio {
                    self.audio.start();
                }
                last_mode = Some(current_mode);
                // Force immediate keep-alive refresh for static modes
                last_keep_alive = Instant::now() - Duration::from_secs(60);
            }

            match current_mode {
                OperationMode::AllOn => {
                    if last_keep_alive.elapsed() >= Duration::from_secs(30) {
                        self.send_all_on();
                        last_keep_alive = Instant::now();
                    }
                    thread::sleep(Duration::from_millis(100));
                }

                OperationMode::TwinklingStars => {
                    let (left_grid, right_grid) = {
                        let mut rt = self.runtime.lock().expect("runtime lock poisoned");
                        let l = update_stars_frame(&mut rt.left_stars, cfg.star_density);
                        let r = update_stars_frame(&mut rt.right_stars, cfg.star_density);
                        (l, r)
                    };
                    self.controller.draw_dual_frame(&left_grid, &right_grid);
                    thread::sleep(Duration::from_millis(100));
                }

                OperationMode::HorizontalWaveform => {
                    if self.audio.has_active_stream() {
                        let chunk = self.audio.take_stereo_frames(AUDIO_CHUNK_FRAMES);
                        let (left_grid, right_grid) = {
                            let mut rt = self.runtime.lock().expect("runtime lock poisoned");
                            process_horizontal_wave(&mut rt, &cfg, chunk.as_ref())
                        };
                        self.controller.draw_dual_frame(&left_grid, &right_grid);
                        thread::sleep(Duration::from_millis(25));
                    } else {
                        // Flat center line when audio stream is inactive
                        let mut flat = EMPTY_GRID;
                        for row in &mut flat {
                            row[16] = true;
                            row[17] = true;
                        }
                        self.controller.draw_dual_frame(&flat, &flat);
                        thread::sleep(Duration::from_millis(100));
                    }
                }

                OperationMode::VerticalSpectrum => {
                    if self.audio.has_active_stream() {
                        let chunk = self.audio.take_stereo_frames(AUDIO_CHUNK_FRAMES);
                        let (left_grid, right_grid) = {
                            let mut rt = self.runtime.lock().expect("runtime lock poisoned");
                            process_vertical_spectrum(
                                &mut rt,
                                &cfg,
                                chunk.as_ref(),
                                &*fft,
                                &hanning,
                                &bin_edges,
                            )
                        };
                        self.controller.draw_dual_frame(&left_grid, &right_grid);
                        thread::sleep(Duration::from_millis(25));
                    } else {
                        self.controller.draw_dual_frame(&EMPTY_GRID, &EMPTY_GRID);
                        thread::sleep(Duration::from_millis(100));
                    }
                }

                OperationMode::SystemStatus => {
                    let (left_grid, right_grid) = {
                        let mut rt = self.runtime.lock().expect("runtime lock poisoned");
                        step_system_status_smoothing(&mut rt);
                        let l = build_system_status_grid(&rt, &cfg, PanelSide::Left);
                        let r = build_system_status_grid(&rt, &cfg, PanelSide::Right);
                        (l, r)
                    };
                    self.controller.draw_dual_frame(&left_grid, &right_grid);
                    thread::sleep(Duration::from_millis(33));
                }

                OperationMode::Off => {
                    if last_keep_alive.elapsed() >= Duration::from_secs(30) {
                        self.controller.clear_all();
                        last_keep_alive = Instant::now();
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }

        self.audio.stop();
    }
}

// =============================================================================
// Pure DSP & Rendering Functions (100% faithful to led_controller_app.py)
// =============================================================================

fn update_stars_frame(active_stars: &mut HashSet<(usize, usize)>, star_density: f32) -> Grid {
    let mut rng = rand::thread_rng();
    let target_count = ((MATRIX_WIDTH * MATRIX_HEIGHT) as f32 * star_density) as usize;

    active_stars.retain(|_| rng.gen::<f32>() > 0.15);
    while active_stars.len() < target_count {
        let y = rng.gen_range(0..MATRIX_WIDTH);
        let x = rng.gen_range(0..MATRIX_HEIGHT);
        active_stars.insert((y, x));
    }

    let mut grid = EMPTY_GRID;
    for &(y, x) in active_stars.iter() {
        grid[y][x] = true;
    }
    grid
}

fn update_agc(rt: &mut RuntimeState, cfg: &AppConfig, left: &[f32], right: &[f32]) {
    let mut frame_max_amp = 0.0f32;
    for &s in left.iter().chain(right.iter()) {
        let a = s.abs();
        if a > frame_max_amp {
            frame_max_amp = a;
        }
    }

    if frame_max_amp > rt.recent_max_amp {
        rt.recent_max_amp = rt.recent_max_amp * 0.15 + frame_max_amp * 0.85;
    } else {
        rt.recent_max_amp = rt.recent_max_amp * 0.995 + frame_max_amp * 0.005;
    }
    rt.recent_max_amp = rt.recent_max_amp.max(0.018);

    if cfg.auto_gain_enabled {
        let target_gain = (0.85 / rt.recent_max_amp).clamp(0.2, 6.0);
        rt.waveform_gain = rt.waveform_gain * 0.92 + target_gain * 0.08;
    } else {
        rt.waveform_gain = cfg.manual_waveform_gain;
    }
}

fn process_horizontal_wave(
    rt: &mut RuntimeState,
    cfg: &AppConfig,
    chunk: Option<&(Vec<f32>, Vec<f32>)>,
) -> (Grid, Grid) {
    let Some((raw_l, raw_r)) = chunk else {
        for y in 0..MATRIX_WIDTH {
            rt.left_horiz_smooth[y] *= 0.75;
            rt.right_horiz_smooth[y] *= 0.75;
        }
        return (
            build_horizontal_grid(&rt.left_horiz_smooth, cfg),
            build_horizontal_grid(&rt.right_horiz_smooth, cfg),
        );
    };

    update_agc(rt, cfg, raw_l, raw_r);
    let gain = rt.waveform_gain;

    if cfg.stereo_separation {
        smooth_waveform_channel(raw_l, &mut rt.left_horiz_smooth, gain, cfg.noise_gate);
        smooth_waveform_channel(raw_r, &mut rt.right_horiz_smooth, gain, cfg.noise_gate);
    } else {
        let mono: Vec<f32> = raw_l
            .iter()
            .zip(raw_r.iter())
            .map(|(l, r)| 0.5 * (l + r))
            .collect();
        smooth_waveform_channel(&mono, &mut rt.left_horiz_smooth, gain, cfg.noise_gate);
        smooth_waveform_channel(&mono, &mut rt.right_horiz_smooth, gain, cfg.noise_gate);
    }

    (
        build_horizontal_grid(&rt.left_horiz_smooth, cfg),
        build_horizontal_grid(&rt.right_horiz_smooth, cfg),
    )
}

fn smooth_waveform_channel(
    samples: &[f32],
    smooth_buf: &mut [f32; MATRIX_WIDTH],
    gain: f32,
    noise_gate: f32,
) {
    if samples.is_empty() {
        for v in smooth_buf.iter_mut() {
            *v *= 0.75;
        }
        return;
    }

    let step = (samples.len() / MATRIX_WIDTH).max(1);
    for y in 0..MATRIX_WIDTH {
        let start = y * step;
        let end = (start + step).min(samples.len());
        let peak = if start < end {
            samples[start..end]
                .iter()
                .map(|s| s.abs())
                .fold(0.0f32, f32::max)
        } else {
            0.0
        };

        let mut raw_amp = (peak * gain).min(1.0);
        let envelope = (PI * (y as f32) / 8.0).sin().max(0.0).powf(1.3);
        raw_amp *= 0.1 + 0.9 * envelope;

        if raw_amp > smooth_buf[y] {
            smooth_buf[y] = smooth_buf[y] * 0.15 + raw_amp * 0.85;
        } else {
            smooth_buf[y] = smooth_buf[y] * 0.72 + raw_amp * 0.28;
        }

        if smooth_buf[y] < noise_gate {
            smooth_buf[y] = 0.0;
        }
    }
}

fn build_horizontal_grid(smooth_buf: &[f32; MATRIX_WIDTH], cfg: &AppConfig) -> Grid {
    let mut grid = EMPTY_GRID;
    for y in 0..MATRIX_WIDTH {
        let amplitude = smooth_buf[y];
        let spread = ((amplitude * 16.5) as usize).min(16);

        if amplitude > cfg.noise_gate {
            match cfg.waveform_mirror_type {
                MirrorType::Edges => {
                    grid[y][0] = true;
                    grid[y][33] = true;
                    for d in 1..=spread {
                        if d <= 16 {
                            grid[y][d] = true;
                        }
                        if 33 >= d && 33 - d >= 17 {
                            grid[y][33 - d] = true;
                        }
                    }
                }
                MirrorType::Center => {
                    grid[y][16] = true;
                    grid[y][17] = true;
                    for d in 1..=spread {
                        if 16 >= d {
                            grid[y][16 - d] = true;
                        }
                        if 17 + d <= 33 {
                            grid[y][17 + d] = true;
                        }
                    }
                }
            }
        }
    }
    grid
}

fn precompute_hanning(len: usize) -> Vec<f32> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f32;
    (0..len)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * (i as f32) / denom).cos())
        .collect()
}

fn precompute_log_bin_edges(num_bins: usize) -> [usize; MATRIX_WIDTH + 1] {
    let max_bin = (num_bins.saturating_sub(1)).max(1) as f32;
    let log_max = max_bin.log10();
    let mut edges = [0usize; MATRIX_WIDTH + 1];
    for i in 0..=MATRIX_WIDTH {
        let exp = (i as f32) * log_max / (MATRIX_WIDTH as f32);
        edges[i] = (10.0f32.powf(exp) as usize).min(num_bins - 1);
    }
    edges
}

fn process_vertical_spectrum(
    rt: &mut RuntimeState,
    cfg: &AppConfig,
    chunk: Option<&(Vec<f32>, Vec<f32>)>,
    fft: &dyn rustfft::Fft<f32>,
    hanning: &[f32],
    bin_edges: &[usize; MATRIX_WIDTH + 1],
) -> (Grid, Grid) {
    let Some((raw_l, raw_r)) = chunk else {
        for y in 0..MATRIX_WIDTH {
            rt.left_spec_smooth[y] *= 0.8;
            rt.right_spec_smooth[y] *= 0.8;
            rt.left_spec_peaks[y] = (rt.left_spec_peaks[y] - 0.65).max(0.0);
            rt.right_spec_peaks[y] = (rt.right_spec_peaks[y] - 0.65).max(0.0);
        }
        return (
            build_spectrum_grid(&rt.left_spec_smooth, &rt.left_spec_peaks, cfg, PanelSide::Left),
            build_spectrum_grid(
                &rt.right_spec_smooth,
                &rt.right_spec_peaks,
                cfg,
                PanelSide::Right,
            ),
        );
    };

    update_agc(rt, cfg, raw_l, raw_r);
    let gain = rt.waveform_gain;

    if cfg.stereo_separation {
        analyze_spectrum_channel(
            raw_l,
            &mut rt.left_spec_smooth,
            &mut rt.left_spec_peaks,
            &mut rt.left_spec_hold,
            gain,
            cfg.noise_gate,
            fft,
            hanning,
            bin_edges,
        );
        analyze_spectrum_channel(
            raw_r,
            &mut rt.right_spec_smooth,
            &mut rt.right_spec_peaks,
            &mut rt.right_spec_hold,
            gain,
            cfg.noise_gate,
            fft,
            hanning,
            bin_edges,
        );
    } else {
        let mono: Vec<f32> = raw_l
            .iter()
            .zip(raw_r.iter())
            .map(|(l, r)| 0.5 * (l + r))
            .collect();
        analyze_spectrum_channel(
            &mono,
            &mut rt.left_spec_smooth,
            &mut rt.left_spec_peaks,
            &mut rt.left_spec_hold,
            gain,
            cfg.noise_gate,
            fft,
            hanning,
            bin_edges,
        );
        analyze_spectrum_channel(
            &mono,
            &mut rt.right_spec_smooth,
            &mut rt.right_spec_peaks,
            &mut rt.right_spec_hold,
            gain,
            cfg.noise_gate,
            fft,
            hanning,
            bin_edges,
        );
    }

    (
        build_spectrum_grid(&rt.left_spec_smooth, &rt.left_spec_peaks, cfg, PanelSide::Left),
        build_spectrum_grid(
            &rt.right_spec_smooth,
            &rt.right_spec_peaks,
            cfg,
            PanelSide::Right,
        ),
    )
}

#[allow(clippy::too_many_arguments)]
fn analyze_spectrum_channel(
    samples: &[f32],
    smooth_buf: &mut [f32; MATRIX_WIDTH],
    peaks_buf: &mut [f32; MATRIX_WIDTH],
    hold_buf: &mut [u32; MATRIX_WIDTH],
    gain: f32,
    noise_gate: f32,
    fft: &dyn rustfft::Fft<f32>,
    hanning: &[f32],
    bin_edges: &[usize; MATRIX_WIDTH + 1],
) {
    if samples.len() != AUDIO_CHUNK_FRAMES {
        for y in 0..MATRIX_WIDTH {
            smooth_buf[y] *= 0.8;
            peaks_buf[y] = (peaks_buf[y] - 0.65).max(0.0);
        }
        return;
    }

    let mut buffer: Vec<Complex<f32>> = samples
        .iter()
        .zip(hanning.iter())
        .map(|(&s, &w)| Complex::new(s * w, 0.0))
        .collect();
    fft.process(&mut buffer);

    let rfft_len = AUDIO_CHUNK_FRAMES / 2 + 1;
    let mags: Vec<f32> = buffer[..rfft_len].iter().map(|c| c.norm()).collect();

    for y in 0..MATRIX_WIDTH {
        let start_bin = bin_edges[y];
        let mut end_bin = bin_edges[y + 1];
        if start_bin >= end_bin {
            end_bin = (start_bin + 1).min(rfft_len);
        }
        let slice = &mags[start_bin..end_bin];
        let band_mag = if slice.is_empty() {
            0.0
        } else {
            slice.iter().sum::<f32>() / (slice.len() as f32)
        };

        // Samples are already normalized to -1..1 (equivalent to int16 / 32768.0)
        let mut norm_mag = (band_mag / (AUDIO_CHUNK_FRAMES as f32)) * gain * 25.0;
        norm_mag = norm_mag.max(0.0).powf(0.65).min(1.0);

        let compensation = 1.0 + (y as f32).powf(1.3) * 0.18;
        norm_mag = (norm_mag * compensation).min(1.0);

        if norm_mag > smooth_buf[y] {
            smooth_buf[y] = smooth_buf[y] * 0.08 + norm_mag * 0.92;
        } else {
            smooth_buf[y] = smooth_buf[y] * 0.72 + norm_mag * 0.28;
        }

        if smooth_buf[y] < noise_gate {
            smooth_buf[y] = 0.0;
        }
    }

    for y in 0..MATRIX_WIDTH {
        let current_h = smooth_buf[y] * 33.0;
        if current_h >= peaks_buf[y] {
            peaks_buf[y] = current_h;
            hold_buf[y] = 6;
        } else if hold_buf[y] > 0 {
            hold_buf[y] -= 1;
        } else {
            peaks_buf[y] = (peaks_buf[y] - 0.65).max(current_h);
        }
        peaks_buf[y] = peaks_buf[y].clamp(0.0, 33.0);
    }
}

fn build_spectrum_grid(
    smooth_buf: &[f32; MATRIX_WIDTH],
    peaks_buf: &[f32; MATRIX_WIDTH],
    cfg: &AppConfig,
    side: PanelSide,
) -> Grid {
    let mut grid = EMPTY_GRID;
    for y in 0..MATRIX_WIDTH {
        let height = ((smooth_buf[y] * 33.0) as usize).min(33);
        for x in (MATRIX_HEIGHT - height)..MATRIX_HEIGHT {
            grid[y][x] = true;
        }

        if cfg.show_spectrum_peaks {
            let peak_h = peaks_buf[y];
            if peak_h > 0.1 {
                let peak_idx = (33.0 - peak_h).round() as isize;
                if (0..MATRIX_HEIGHT as isize).contains(&peak_idx) {
                    grid[y][peak_idx as usize] = true;
                }
            }
        }
    }

    let (flip_v, flip_h) = match side {
        PanelSide::Left => (cfg.left_flip_v, cfg.left_flip_h),
        PanelSide::Right => (cfg.right_flip_v, cfg.right_flip_h),
    };
    apply_flips(&grid, flip_v, flip_h)
}

fn step_system_status_smoothing(rt: &mut RuntimeState) {
    rt.sys_cpu_smooth = rt.sys_cpu_smooth * 0.90 + rt.metrics.cpu_percent * 0.10;
    rt.sys_gpu_smooth = rt.sys_gpu_smooth * 0.90 + rt.metrics.gpu_percent * 0.10;
    rt.sys_ram_smooth = rt.sys_ram_smooth * 0.90 + rt.metrics.ram_percent * 0.10;
    rt.sys_disk_smooth = rt.sys_disk_smooth * 0.90 + rt.metrics.disk_percent * 0.10;

    fn update_peak(smooth: f32, peak: &mut f32, hold: &mut u32) {
        if smooth >= *peak {
            *peak = smooth;
            *hold = 30;
        } else if *hold > 0 {
            *hold -= 1;
        } else {
            *peak = (*peak - 0.4).max(smooth);
        }
    }

    update_peak(rt.sys_cpu_smooth, &mut rt.sys_cpu_peak, &mut rt.sys_cpu_hold);
    update_peak(rt.sys_gpu_smooth, &mut rt.sys_gpu_peak, &mut rt.sys_gpu_hold);
    update_peak(rt.sys_ram_smooth, &mut rt.sys_ram_peak, &mut rt.sys_ram_hold);
    update_peak(
        rt.sys_disk_smooth,
        &mut rt.sys_disk_peak,
        &mut rt.sys_disk_hold,
    );
}

fn build_system_status_grid(rt: &RuntimeState, cfg: &AppConfig, side: PanelSide) -> Grid {
    let mut grid = EMPTY_GRID;
    let (flip_v, flip_h) = match side {
        PanelSide::Left => (cfg.left_flip_v, cfg.left_flip_h),
        PanelSide::Right => (cfg.right_flip_v, cfg.right_flip_h),
    };

    let (top_smooth, top_peak, bottom_smooth, bottom_peak, left_letter, right_letter) = match side {
        PanelSide::Left => {
            if flip_h {
                (
                    rt.sys_gpu_smooth,
                    rt.sys_gpu_peak,
                    rt.sys_cpu_smooth,
                    rt.sys_cpu_peak,
                    'C',
                    'G',
                )
            } else {
                (
                    rt.sys_cpu_smooth,
                    rt.sys_cpu_peak,
                    rt.sys_gpu_smooth,
                    rt.sys_gpu_peak,
                    'C',
                    'G',
                )
            }
        }
        PanelSide::Right => {
            if flip_h {
                (
                    rt.sys_disk_smooth,
                    rt.sys_disk_peak,
                    rt.sys_ram_smooth,
                    rt.sys_ram_peak,
                    'R',
                    'D',
                )
            } else {
                (
                    rt.sys_ram_smooth,
                    rt.sys_ram_peak,
                    rt.sys_disk_smooth,
                    rt.sys_disk_peak,
                    'R',
                    'D',
                )
            }
        }
    };

    // Top bar (y: 0..4, x: 6..34, max 28 pixels)
    let top_h = ((top_smooth * 28.0 / 100.0) as usize).min(28);
    for y in 0..4 {
        for x in (MATRIX_HEIGHT - top_h)..MATRIX_HEIGHT {
            grid[y][x] = true;
        }
    }
    if cfg.show_spectrum_peaks {
        let peak_idx = (33.0 - top_peak * 27.0 / 100.0).round() as isize;
        if (6..=33).contains(&peak_idx) {
            for y in 0..4 {
                grid[y][peak_idx as usize] = true;
            }
        }
    }

    // Bottom bar (y: 5..9, x: 6..34, max 28 pixels)
    let bottom_h = ((bottom_smooth * 28.0 / 100.0) as usize).min(28);
    for y in 5..9 {
        for x in (MATRIX_HEIGHT - bottom_h)..MATRIX_HEIGHT {
            grid[y][x] = true;
        }
    }
    if cfg.show_spectrum_peaks {
        let peak_idx = (33.0 - bottom_peak * 27.0 / 100.0).round() as isize;
        if (6..=33).contains(&peak_idx) {
            for y in 5..9 {
                grid[y][peak_idx as usize] = true;
            }
        }
    }

    // Apply geometric flips to progress bars FIRST
    grid = apply_flips(&grid, flip_v, flip_h);

    // Overlay letter headers AFTER flipping so they are never mirrored
    for (x_offset, y_indices) in status_letter_pixels(left_letter).iter().enumerate() {
        for &y_offset in *y_indices {
            grid[y_offset][x_offset] = true;
        }
    }
    for (x_offset, y_indices) in status_letter_pixels(right_letter).iter().enumerate() {
        for &y_offset in *y_indices {
            grid[y_offset + 5][x_offset] = true;
        }
    }

    grid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_status_grid_draws_unmirrored_headers() {
        let mut rt = RuntimeState::new(1.0);
        rt.sys_cpu_smooth = 50.0;
        rt.sys_gpu_smooth = 25.0;
        let mut cfg = AppConfig::default();
        cfg.left_flip_h = true;

        let grid = build_system_status_grid(&rt, &cfg, PanelSide::Left);
        // Header 'C' at y=0..4, x=0 should all be lit regardless of left_flip_h
        assert!(grid[0][0] && grid[1][0] && grid[2][0] && grid[3][0]);
        // Header 'G' at y=5..9, x=0 should all be lit
        assert!(grid[5][0] && grid[6][0] && grid[7][0] && grid[8][0]);
    }

    #[test]
    fn horizontal_wave_center_vs_edges_mirror() {
        let buf = [0.5f32; MATRIX_WIDTH];
        let mut cfg = AppConfig::default();
        cfg.noise_gate = 0.05;

        cfg.waveform_mirror_type = MirrorType::Center;
        let center_grid = build_horizontal_grid(&buf, &cfg);
        assert!(center_grid[4][16] && center_grid[4][17]);
        assert!(!center_grid[4][0]);

        cfg.waveform_mirror_type = MirrorType::Edges;
        let edges_grid = build_horizontal_grid(&buf, &cfg);
        assert!(edges_grid[4][0] && edges_grid[4][33]);
    }

    #[test]
    fn fft_spectrum_produces_valid_grid() {
        let mut rt = RuntimeState::new(1.0);
        let cfg = AppConfig::default();
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(AUDIO_CHUNK_FRAMES);
        let hanning = precompute_hanning(AUDIO_CHUNK_FRAMES);
        let bin_edges = precompute_log_bin_edges(AUDIO_CHUNK_FRAMES / 2 + 1);

        // 440Hz-ish sine wave
        let sine: Vec<f32> = (0..AUDIO_CHUNK_FRAMES)
            .map(|i| (2.0 * PI * 10.0 * (i as f32) / AUDIO_CHUNK_FRAMES as f32).sin() * 0.8)
            .collect();
        let chunk = (sine.clone(), sine);

        let (left, right) =
            process_vertical_spectrum(&mut rt, &cfg, Some(&chunk), &*fft, &hanning, &bin_edges);
        let lit_left: usize = left.iter().flatten().filter(|&&b| b).count();
        let lit_right: usize = right.iter().flatten().filter(|&&b| b).count();
        assert!(lit_left > 0, "expected spectrum LEDs to light up");
        assert_eq!(lit_left, lit_right);
    }
}
