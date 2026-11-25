/// Power and USB COM port lifecycle events used to automatically recover
/// after Windows Sleep, Modern Standby (S0ix), Hibernate, or USB hot-plug.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    Suspend,
    Resume,
    ComPortArrived,
    ComPortRemoved,
}

#[cfg(windows)]
mod win_impl {
    use super::PowerEvent;
    use crossbeam_channel::{unbounded, Receiver, Sender};
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};
    use windows::core::{w, GUID, PCWSTR};
    use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{
        PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostMessageW, PostQuitMessage, RegisterClassW, RegisterDeviceNotificationW,
        TranslateMessage, UnregisterDeviceNotification, DBT_DEVICEARRIVAL,
        DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_DEVICEINTERFACE, DEVICE_NOTIFY_CALLBACK,
        DEVICE_NOTIFY_WINDOW_HANDLE, DEV_BROADCAST_DEVICEINTERFACE_W, DEV_BROADCAST_HDR,
        HDEVNOTIFY, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, WM_CLOSE,
        WM_DESTROY, WM_DEVICECHANGE, WM_POWERBROADCAST, WNDCLASSW, WS_OVERLAPPED,
    };

    /// Standard Windows COM port device interface GUID: {86E0D1E0-8089-11D0-9CE4-08003E301F73}
    const GUID_DEVINTERFACE_COMPORT: GUID =
        GUID::from_u128(0x86E0D1E0_8089_11D0_9CE4_08003E301F73);

    struct EventEmitter {
        tx: Sender<PowerEvent>,
        last_event: Mutex<Option<(PowerEvent, Instant)>>,
    }

    impl EventEmitter {
        fn emit(&self, ev: PowerEvent) {
            // Deduplicate identical Suspend/Resume events fired by both
            // PowerRegisterSuspendResumeNotification and WM_POWERBROADCAST within 1.5s.
            let mut last = self.last_event.lock().expect("power dedup lock poisoned");
            let now = Instant::now();
            if let Some((prev_ev, prev_time)) = *last {
                let dedup_window = match ev {
                    PowerEvent::Suspend | PowerEvent::Resume => Duration::from_millis(1500),
                    PowerEvent::ComPortArrived | PowerEvent::ComPortRemoved => {
                        Duration::from_millis(250)
                    }
                };
                if prev_ev == ev && now.duration_since(prev_time) < dedup_window {
                    return;
                }
            }
            *last = Some((ev, now));
            drop(last);

            log::info!("Windows power/device event detected: {ev:?}");
            let _ = self.tx.send(ev);
        }
    }

    static GLOBAL_EMITTER: OnceLock<Arc<EventEmitter>> = OnceLock::new();

    unsafe extern "system" fn suspend_resume_callback(
        context: *const c_void,
        event_type: u32,
        _setting: *const c_void,
    ) -> u32 {
        if context.is_null() {
            return 0;
        }
        let emitter = &*(context as *const EventEmitter);
        match event_type {
            x if x == PBT_APMSUSPEND => emitter.emit(PowerEvent::Suspend),
            x if x == PBT_APMRESUMEAUTOMATIC || x == PBT_APMRESUMESUSPEND => {
                emitter.emit(PowerEvent::Resume);
            }
            _ => {}
        }
        0
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_POWERBROADCAST => {
                if let Some(emitter) = GLOBAL_EMITTER.get() {
                    let wp = wparam.0 as u32;
                    if wp == PBT_APMSUSPEND {
                        emitter.emit(PowerEvent::Suspend);
                    } else if wp == PBT_APMRESUMEAUTOMATIC || wp == PBT_APMRESUMESUSPEND {
                        emitter.emit(PowerEvent::Resume);
                    }
                }
                LRESULT(1)
            }
            WM_DEVICECHANGE => {
                if let Some(emitter) = GLOBAL_EMITTER.get() {
                    let wp = wparam.0 as u32;
                    if wp == DBT_DEVICEARRIVAL || wp == DBT_DEVICEREMOVECOMPLETE {
                        let is_com_interface = if lparam.0 != 0 {
                            let hdr = &*(lparam.0 as *const DEV_BROADCAST_HDR);
                            hdr.dbch_devicetype == DBT_DEVTYP_DEVICEINTERFACE
                        } else {
                            true
                        };
                        if is_com_interface {
                            if wp == DBT_DEVICEARRIVAL {
                                emitter.emit(PowerEvent::ComPortArrived);
                            } else {
                                emitter.emit(PowerEvent::ComPortRemoved);
                            }
                        }
                    }
                }
                LRESULT(1)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub struct PowerMonitor {
        hwnd_raw: Arc<AtomicIsize>,
        thread: Option<JoinHandle<()>>,
    }

    impl PowerMonitor {
        pub fn start() -> (Self, Receiver<PowerEvent>) {
            let (tx, rx) = unbounded();
            let emitter = Arc::new(EventEmitter {
                tx,
                last_event: Mutex::new(None),
            });
            let _ = GLOBAL_EMITTER.set(Arc::clone(&emitter));

            let hwnd_raw = Arc::new(AtomicIsize::new(0));
            let hwnd_clone = Arc::clone(&hwnd_raw);

            let handle = thread::Builder::new()
                .name("win-power-monitor".into())
                .spawn(move || unsafe {
                    // 1. Register Modern Standby (S0ix) + S3/Hibernate callback notification
                    let params = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                        Callback: Some(suspend_resume_callback),
                        Context: Arc::as_ptr(&emitter) as *mut c_void,
                    };
                    let mut power_handle_ptr: *mut c_void = std::ptr::null_mut();
                    let reg_status = PowerRegisterSuspendResumeNotification(
                        DEVICE_NOTIFY_CALLBACK,
                        HANDLE(&params as *const _ as *mut c_void),
                        &mut power_handle_ptr,
                    );
                    let power_handle = HPOWERNOTIFY(power_handle_ptr as isize);
                    let power_registered = reg_status.is_ok();
                    if power_registered {
                        log::info!("Registered Windows Modern Standby/Suspend-Resume notification.");
                    } else {
                        log::warn!(
                            "PowerRegisterSuspendResumeNotification failed: {:?}; relying on WM_POWERBROADCAST.",
                            reg_status
                        );
                    }

                    // 2. Create a hidden top-level window (NOT HWND_MESSAGE, which cannot receive broadcasts)
                    let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null())
                        .map(|h| h.into())
                        .unwrap_or_default();
                    let class_name = w!("Framework16LedMatrixPowerWatcher");

                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(wnd_proc),
                        hInstance: hinstance,
                        lpszClassName: class_name,
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&wc);

                    let hwnd = match CreateWindowExW(
                        Default::default(),
                        class_name,
                        w!("Framework16LedMatrixPowerWatcher"),
                        WS_OVERLAPPED,
                        0,
                        0,
                        0,
                        0,
                        HWND::default(),
                        None,
                        hinstance,
                        None,
                    ) {
                        Ok(h) => h,
                        Err(err) => {
                            log::error!("Failed to create power watcher window: {err}");
                            if power_registered {
                                let _ = PowerUnregisterSuspendResumeNotification(power_handle);
                            }
                            return;
                        }
                    };

                    hwnd_clone.store(hwnd.0 as isize, Ordering::SeqCst);

                    // 3. Register for USB COM port arrival/removal notifications
                    let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                        dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                        dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
                        dbcc_reserved: 0,
                        dbcc_classguid: GUID_DEVINTERFACE_COMPORT,
                        dbcc_name: [0],
                    };
                    let dev_notify: Option<HDEVNOTIFY> = RegisterDeviceNotificationW(
                        HANDLE(hwnd.0),
                        &filter as *const _ as *const c_void,
                        DEVICE_NOTIFY_WINDOW_HANDLE,
                    )
                    .ok();

                    if dev_notify.is_some() {
                        log::info!("Registered COM port hot-plug notifications (WM_DEVICECHANGE).");
                    } else {
                        log::warn!("Failed to register COM port device notifications.");
                    }

                    // 4. Pump Win32 message loop until shutdown
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    if let Some(dn) = dev_notify {
                        let _ = UnregisterDeviceNotification(dn);
                    }
                    if power_registered {
                        let _ = PowerUnregisterSuspendResumeNotification(power_handle);
                    }
                    hwnd_clone.store(0, Ordering::SeqCst);
                })
                .expect("failed to spawn power monitor thread");

            (
                Self {
                    hwnd_raw,
                    thread: Some(handle),
                },
                rx,
            )
        }
    }

    impl Drop for PowerMonitor {
        fn drop(&mut self) {
            let raw = self.hwnd_raw.load(Ordering::SeqCst);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut c_void), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }
}

#[cfg(not(windows))]
mod stub_impl {
    use super::PowerEvent;
    use crossbeam_channel::{unbounded, Receiver};

    pub struct PowerMonitor;

    impl PowerMonitor {
        pub fn start() -> (Self, Receiver<PowerEvent>) {
            let (_tx, rx) = unbounded();
            (Self, rx)
        }
    }
}

#[cfg(windows)]
pub use win_impl::PowerMonitor;
#[cfg(not(windows))]
pub use stub_impl::PowerMonitor;
