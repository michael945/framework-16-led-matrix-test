use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Maximum buffered stereo frames (~85ms at 48kHz) to keep latency snappy.
const MAX_QUEUED_FRAMES: usize = 4096;

#[derive(Default)]
struct SharedAudioBuffer {
    frames: VecDeque<(f32, f32)>,
    device_name: String,
    active_stream: bool,
}

/// Cross-platform handle to the WASAPI Loopback audio capture thread.
pub struct AudioCaptureManager {
    shared: Arc<Mutex<SharedAudioBuffer>>,
    stop_flag: Arc<AtomicBool>,
    rescan_flag: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AudioCaptureManager {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(SharedAudioBuffer {
                frames: VecDeque::with_capacity(MAX_QUEUED_FRAMES),
                device_name: "Not Active".to_string(),
                active_stream: false,
            })),
            stop_flag: Arc::new(AtomicBool::new(false)),
            rescan_flag: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        }
    }

    pub fn active_device_name(&self) -> String {
        self.shared
            .lock()
            .map(|s| s.device_name.clone())
            .unwrap_or_else(|_| "Not Active".to_string())
    }

    pub fn has_active_stream(&self) -> bool {
        self.shared
            .lock()
            .map(|s| s.active_stream)
            .unwrap_or(false)
    }

    /// Pop `count` stereo frames normalized to `-1.0..=1.0`.
    /// Returns `None` if fewer than `count` frames are currently queued.
    pub fn take_stereo_frames(&self, count: usize) -> Option<(Vec<f32>, Vec<f32>)> {
        let mut buf = self.shared.lock().ok()?;
        if buf.frames.len() < count {
            return None;
        }
        // If backlog built up (e.g. thread pause), drop oldest samples so visuals stay real-time
        if buf.frames.len() > count * 3 {
            let excess = buf.frames.len() - count * 2;
            buf.frames.drain(..excess);
        }
        let mut left = Vec::with_capacity(count);
        let mut right = Vec::with_capacity(count);
        for _ in 0..count {
            if let Some((l, r)) = buf.frames.pop_front() {
                left.push(l);
                right.push(r);
            }
        }
        Some((left, right))
    }

    pub fn start(&self) {
        let mut guard = self.worker.lock().expect("audio worker lock poisoned");
        if guard.is_some() {
            // Already running; request a clean rescan if needed
            return;
        }
        self.stop_flag.store(false, Ordering::SeqCst);
        self.rescan_flag.store(false, Ordering::SeqCst);
        if let Ok(mut buf) = self.shared.lock() {
            buf.frames.clear();
            buf.device_name = "Scanning...".to_string();
        }

        let shared = Arc::clone(&self.shared);
        let stop_flag = Arc::clone(&self.stop_flag);
        let rescan_flag = Arc::clone(&self.rescan_flag);

        let handle = std::thread::Builder::new()
            .name("wasapi-loopback".into())
            .spawn(move || {
                run_capture_loop(shared, stop_flag, rescan_flag);
            })
            .expect("failed to spawn audio capture thread");

        *guard = Some(handle);
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let handle = {
            let mut guard = self.worker.lock().expect("audio worker lock poisoned");
            guard.take()
        };
        if let Some(h) = handle {
            let _ = h.join();
        }
        if let Ok(mut buf) = self.shared.lock() {
            buf.frames.clear();
            buf.active_stream = false;
            buf.device_name = "Not Active".to_string();
        }
    }

    pub fn trigger_rescan(&self) {
        if let Ok(mut buf) = self.shared.lock() {
            buf.frames.clear();
            buf.device_name = "Scanning...".to_string();
        }
        self.rescan_flag.store(true, Ordering::SeqCst);
    }
}

impl Drop for AudioCaptureManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
fn run_capture_loop(
    shared: Arc<Mutex<SharedAudioBuffer>>,
    stop_flag: Arc<AtomicBool>,
    rescan_flag: Arc<AtomicBool>,
) {
    use std::ptr;
    use std::slice;
    use std::thread;
    use std::time::Duration;
    use windows::core::{implement, Error, PCWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        eConsole, eMultimedia, eRender, EDataFlow, ERole, IAudioCaptureClient, IAudioClient,
        IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
        AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        DEVICE_STATE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::{
        KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::{
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

    #[implement(IMMNotificationClient)]
    struct DefaultDeviceWatcher {
        rescan_flag: Arc<AtomicBool>,
    }

    impl IMMNotificationClient_Impl for DefaultDeviceWatcher_Impl {
        fn OnDeviceStateChanged(&self, _pwstrdeviceid: &PCWSTR, _dwnewstate: DEVICE_STATE) -> windows::core::Result<()> {
            self.rescan_flag.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
            Ok(())
        }
        fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
            self.rescan_flag.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn OnDefaultDeviceChanged(
            &self,
            flow: EDataFlow,
            _role: ERole,
            _pwstrdefaultdeviceid: &PCWSTR,
        ) -> windows::core::Result<()> {
            if flow == eRender {
                log::info!("Default audio render device changed; scheduling WASAPI loopback rebind.");
                self.rescan_flag.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
        fn OnPropertyValueChanged(&self, _pwstrdeviceid: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    enum SampleEncoding {
        F32,
        I16,
        I32,
    }

    unsafe fn get_device_friendly_name(device: &IMMDevice) -> String {
        if let Ok(store) = device.OpenPropertyStore(STGM_READ) {
            if let Ok(prop) = store.GetValue(&PKEY_Device_FriendlyName) {
                if let Ok(pwstr) = PropVariantToStringAlloc(&prop) {
                    let s = pwstr.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
        }
        "Default Windows Audio Loopback".to_string()
    }

    unsafe fn detect_format(fmt_ptr: *const WAVEFORMATEX) -> Option<(usize, SampleEncoding)> {
        if fmt_ptr.is_null() {
            return None;
        }
        let wf = &*fmt_ptr;
        let channels = wf.nChannels as usize;
        if channels == 0 {
            return None;
        }
        let tag = wf.wFormatTag as u32;
        let bits = wf.wBitsPerSample;

        if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
            return Some((channels, SampleEncoding::F32));
        }
        if tag == WAVE_FORMAT_PCM {
            return match bits {
                16 => Some((channels, SampleEncoding::I16)),
                32 => Some((channels, SampleEncoding::I32)),
                _ => None,
            };
        }
        if tag == WAVE_FORMAT_EXTENSIBLE {
            let ext = &*(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
            let sub = ptr::read_unaligned(ptr::addr_of!(ext.SubFormat));
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
                return Some((channels, SampleEncoding::F32));
            }
            if sub == KSDATAFORMAT_SUBTYPE_PCM {
                return match bits {
                    16 => Some((channels, SampleEncoding::I16)),
                    32 => Some((channels, SampleEncoding::I32)),
                    _ => None,
                };
            }
        }
        None
    }

    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let com_initialized = com_hr.is_ok();

        let enumerator: Option<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
        let watcher: Option<IMMNotificationClient> = enumerator.as_ref().and_then(|en| {
            let client: IMMNotificationClient = DefaultDeviceWatcher {
                rescan_flag: Arc::clone(&rescan_flag),
            }
            .into();
            if en.RegisterEndpointNotificationCallback(&client).is_ok() {
                Some(client)
            } else {
                None
            }
        });

        while !stop_flag.load(Ordering::SeqCst) {
            rescan_flag.store(false, Ordering::SeqCst);

            let Some(ref en) = enumerator else {
                if let Ok(mut buf) = shared.lock() {
                    buf.active_stream = false;
                    buf.device_name = "No Device Detected".to_string();
                }
                thread::sleep(Duration::from_secs(2));
                continue;
            };

            let device = en
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .or_else(|_| en.GetDefaultAudioEndpoint(eRender, eMultimedia));

            let device = match device {
                Ok(d) => d,
                Err(err) => {
                    log::warn!("No default WASAPI render endpoint found: {err}");
                    if let Ok(mut buf) = shared.lock() {
                        buf.active_stream = false;
                        buf.device_name = "No Device Detected".to_string();
                    }
                    thread::sleep(Duration::from_millis(1000));
                    continue;
                }
            };

            let friendly_name = get_device_friendly_name(&device);
            let audio_client: IAudioClient = match device.Activate(CLSCTX_ALL, None) {
                Ok(c) => c,
                Err(err) => {
                    log::warn!("Failed to activate IAudioClient for '{friendly_name}': {err}");
                    thread::sleep(Duration::from_millis(1000));
                    continue;
                }
            };

            let mix_fmt = match audio_client.GetMixFormat() {
                Ok(f) => f,
                Err(err) => {
                    log::warn!("GetMixFormat failed for '{friendly_name}': {err}");
                    thread::sleep(Duration::from_millis(1000));
                    continue;
                }
            };

            let parsed = detect_format(mix_fmt);
            // 100ms buffer in 100-nanosecond reference-time units
            let buffer_duration_hns: i64 = 1_000_000;
            let init_res = audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                buffer_duration_hns,
                0,
                mix_fmt,
                None,
            );
            CoTaskMemFree(Some(mix_fmt as *const _));

            let Some((channels, encoding)) = parsed else {
                log::warn!("Unsupported WASAPI mix format on '{friendly_name}'");
                if let Ok(mut buf) = shared.lock() {
                    buf.active_stream = false;
                    buf.device_name = "No Device Detected".to_string();
                }
                thread::sleep(Duration::from_secs(2));
                continue;
            };

            if let Err(err) = init_res {
                log::warn!("IAudioClient::Initialize loopback failed for '{friendly_name}': {err}");
                if let Ok(mut buf) = shared.lock() {
                    buf.active_stream = false;
                    buf.device_name = "No Device Detected".to_string();
                }
                thread::sleep(Duration::from_millis(1000));
                continue;
            }

            let capture_client: IAudioCaptureClient = match audio_client.GetService() {
                Ok(c) => c,
                Err(err) => {
                    log::warn!("Failed to acquire IAudioCaptureClient: {err}");
                    thread::sleep(Duration::from_millis(1000));
                    continue;
                }
            };

            if let Err(err) = audio_client.Start() {
                log::warn!("IAudioClient::Start failed: {err}");
                thread::sleep(Duration::from_millis(1000));
                continue;
            }

            log::info!("WASAPI Loopback active on device: {friendly_name} ({channels} ch)");
            if let Ok(mut buf) = shared.lock() {
                buf.active_stream = true;
                buf.device_name = friendly_name.clone();
            }

            // Inner capture loop
            while !stop_flag.load(Ordering::SeqCst) && !rescan_flag.load(Ordering::SeqCst) {
                let mut packet_len = match capture_client.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(err) => {
                        if is_device_lost(&err) {
                            log::info!("WASAPI endpoint invalidated/reset ({err}); re-acquiring...");
                        } else {
                            log::warn!("GetNextPacketSize error: {err}; re-acquiring...");
                        }
                        break;
                    }
                };

                if packet_len == 0 {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }

                let mut failed = false;
                while packet_len > 0 && !stop_flag.load(Ordering::SeqCst) {
                    let mut data_ptr: *mut u8 = ptr::null_mut();
                    let mut num_frames: u32 = 0;
                    let mut flags: u32 = 0;

                    if let Err(err) = capture_client.GetBuffer(
                        &mut data_ptr,
                        &mut num_frames,
                        &mut flags,
                        None,
                        None,
                    ) {
                        log::warn!("IAudioCaptureClient::GetBuffer failed: {err}");
                        failed = true;
                        break;
                    }

                    let silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                    let n = num_frames as usize;

                    if let Ok(mut buf) = shared.lock() {
                        if silent || data_ptr.is_null() {
                            for _ in 0..n {
                                buf.frames.push_back((0.0, 0.0));
                            }
                        } else {
                            match encoding {
                                SampleEncoding::F32 => {
                                    let samples = slice::from_raw_parts(
                                        data_ptr as *const f32,
                                        n * channels,
                                    );
                                    for frame in samples.chunks_exact(channels) {
                                        let l = frame[0].clamp(-1.0, 1.0);
                                        let r = if channels >= 2 {
                                            frame[1].clamp(-1.0, 1.0)
                                        } else {
                                            l
                                        };
                                        buf.frames.push_back((l, r));
                                    }
                                }
                                SampleEncoding::I16 => {
                                    let samples = slice::from_raw_parts(
                                        data_ptr as *const i16,
                                        n * channels,
                                    );
                                    for frame in samples.chunks_exact(channels) {
                                        let l = (frame[0] as f32) / 32768.0;
                                        let r = if channels >= 2 {
                                            (frame[1] as f32) / 32768.0
                                        } else {
                                            l
                                        };
                                        buf.frames.push_back((l, r));
                                    }
                                }
                                SampleEncoding::I32 => {
                                    let samples = slice::from_raw_parts(
                                        data_ptr as *const i32,
                                        n * channels,
                                    );
                                    for frame in samples.chunks_exact(channels) {
                                        let l = (frame[0] as f32) / (i32::MAX as f32);
                                        let r = if channels >= 2 {
                                            (frame[1] as f32) / (i32::MAX as f32)
                                        } else {
                                            l
                                        };
                                        buf.frames.push_back((l, r));
                                    }
                                }
                            }
                        }
                        if buf.frames.len() > MAX_QUEUED_FRAMES {
                            let drop_n = buf.frames.len() - MAX_QUEUED_FRAMES;
                            buf.frames.drain(..drop_n);
                        }
                    }

                    let _ = capture_client.ReleaseBuffer(num_frames);

                    match capture_client.GetNextPacketSize() {
                        Ok(next) => packet_len = next,
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }

                if failed {
                    break;
                }
            }

            let _ = audio_client.Stop();
            if let Ok(mut buf) = shared.lock() {
                buf.active_stream = false;
            }

            if !stop_flag.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(500));
            }
        }

        if let (Some(en), Some(w)) = (enumerator, watcher) {
            let _ = en.UnregisterEndpointNotificationCallback(&w);
        }
        if com_initialized {
            CoUninitialize();
        }
    }

    fn is_device_lost(err: &Error) -> bool {
        let code = err.code();
        code == AUDCLNT_E_DEVICE_INVALIDATED || code == AUDCLNT_E_SERVICE_NOT_RUNNING
    }
}

#[cfg(not(windows))]
fn run_capture_loop(
    shared: Arc<Mutex<SharedAudioBuffer>>,
    stop_flag: Arc<AtomicBool>,
    _rescan_flag: Arc<AtomicBool>,
) {
    if let Ok(mut buf) = shared.lock() {
        buf.active_stream = false;
        buf.device_name = "WASAPI available on Windows only".to_string();
    }
    while !stop_flag.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}
