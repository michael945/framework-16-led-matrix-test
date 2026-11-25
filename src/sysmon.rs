/// Real-time hardware utilization snapshot (0.0..=100.0).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemMetrics {
    pub cpu_percent: f32,
    pub gpu_percent: f32,
    pub ram_percent: f32,
    pub disk_percent: f32,
}

#[cfg(windows)]
mod win_sysmon {
    use super::SystemMetrics;
    use std::mem::size_of;
    use windows::core::w;
    use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
    use windows::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE,
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
    };
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::Win32::System::Threading::GetSystemTimes;

    fn filetime_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    pub struct SystemMonitor {
        prev_cpu: Option<(u64, u64, u64)>,
        pdh_query: Option<isize>,
        gpu_counter: isize,
        disk_counter: isize,
        pdh_primed: bool,
    }

    impl SystemMonitor {
        pub fn new() -> Self {
            let mut mon = Self {
                prev_cpu: None,
                pdh_query: None,
                gpu_counter: 0,
                disk_counter: 0,
                pdh_primed: false,
            };
            mon.prime_cpu();
            mon
        }

        /// Force reopening PDH counters (e.g. after Windows sleep/hibernate resume).
        pub fn reset_counters(&mut self) {
            self.close_pdh();
            self.prev_cpu = None;
            self.prime_cpu();
        }

        fn prime_cpu(&mut self) {
            unsafe {
                let mut idle = FILETIME::default();
                let mut kernel = FILETIME::default();
                let mut user = FILETIME::default();
                if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                    self.prev_cpu = Some((
                        filetime_to_u64(idle),
                        filetime_to_u64(kernel),
                        filetime_to_u64(user),
                    ));
                }
            }
        }

        fn ensure_pdh_open(&mut self) -> bool {
            if self.pdh_query.is_some() {
                return true;
            }
            unsafe {
                let mut query: isize = 0;
                if PdhOpenQueryW(None, 0, &mut query) != ERROR_SUCCESS.0 {
                    log::warn!("PdhOpenQueryW failed.");
                    return false;
                }

                let mut gpu_counter: isize = 0;
                let gpu_res = PdhAddEnglishCounterW(
                    query,
                    w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"),
                    0,
                    &mut gpu_counter,
                );
                if gpu_res != ERROR_SUCCESS.0 {
                    log::warn!("PdhAddEnglishCounterW for GPU failed: 0x{gpu_res:08X}");
                }

                let mut disk_counter: isize = 0;
                let disk_res = PdhAddEnglishCounterW(
                    query,
                    w!("\\PhysicalDisk(_Total)\\% Disk Time"),
                    0,
                    &mut disk_counter,
                );
                if disk_res != ERROR_SUCCESS.0 {
                    log::warn!("PdhAddEnglishCounterW for Disk failed: 0x{disk_res:08X}");
                }

                let _ = PdhCollectQueryData(query);
                self.pdh_query = Some(query);
                self.gpu_counter = gpu_counter;
                self.disk_counter = disk_counter;
                self.pdh_primed = true;
                true
            }
        }

        fn close_pdh(&mut self) {
            if let Some(q) = self.pdh_query.take() {
                unsafe {
                    let _ = PdhCloseQuery(q);
                }
            }
            self.gpu_counter = 0;
            self.disk_counter = 0;
            self.pdh_primed = false;
        }

        pub fn sample_cpu_and_ram(&mut self) -> (f32, f32) {
            let cpu = self.sample_cpu();
            let ram = self.sample_ram();
            (cpu, ram)
        }

        fn sample_cpu(&mut self) -> f32 {
            unsafe {
                let mut idle = FILETIME::default();
                let mut kernel = FILETIME::default();
                let mut user = FILETIME::default();
                if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_err() {
                    return 0.0;
                }
                let cur = (
                    filetime_to_u64(idle),
                    filetime_to_u64(kernel),
                    filetime_to_u64(user),
                );
                let result = if let Some(prev) = self.prev_cpu {
                    let idle_d = cur.0.saturating_sub(prev.0);
                    let kernel_d = cur.1.saturating_sub(prev.1);
                    let user_d = cur.2.saturating_sub(prev.2);
                    // On Windows, kernel time includes idle time.
                    let total = kernel_d.saturating_add(user_d);
                    if total > 0 {
                        let busy = total.saturating_sub(idle_d);
                        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                self.prev_cpu = Some(cur);
                result
            }
        }

        fn sample_ram(&self) -> f32 {
            unsafe {
                let mut stat = MEMORYSTATUSEX {
                    dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                    ..Default::default()
                };
                if GlobalMemoryStatusEx(&mut stat).is_ok() {
                    (stat.dwMemoryLoad as f32).clamp(0.0, 100.0)
                } else {
                    0.0
                }
            }
        }

        pub fn sample_all(&mut self) -> SystemMetrics {
            let cpu = self.sample_cpu();
            let ram = self.sample_ram();
            let (gpu, disk) = self.sample_pdh_gpu_disk();
            SystemMetrics {
                cpu_percent: cpu,
                gpu_percent: gpu,
                ram_percent: ram,
                disk_percent: disk,
            }
        }

        fn sample_pdh_gpu_disk(&mut self) -> (f32, f32) {
            if !self.ensure_pdh_open() {
                return (0.0, 0.0);
            }
            let Some(query) = self.pdh_query else {
                return (0.0, 0.0);
            };

            unsafe {
                let collect_status = PdhCollectQueryData(query);
                if collect_status != ERROR_SUCCESS.0 {
                    log::warn!("PdhCollectQueryData failed (0x{collect_status:08X}); reopening PDH query.");
                    self.close_pdh();
                    return (0.0, 0.0);
                }

                // 1. GPU max across all *engtype_3D instances (covers both iGPU and RX 7700S dGPU)
                let mut gpu_max: f64 = 0.0;
                if self.gpu_counter != 0 {
                    let mut buf_size: u32 = 0;
                    let mut item_count: u32 = 0;
                    let status = PdhGetFormattedCounterArrayW(
                        self.gpu_counter,
                        PDH_FMT_DOUBLE,
                        &mut buf_size,
                        &mut item_count,
                        None,
                    );
                    if status == PDH_MORE_DATA && buf_size > 0 {
                        let mut raw_buf = vec![0u8; buf_size as usize];
                        let items_ptr =
                            raw_buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
                        let status2 = PdhGetFormattedCounterArrayW(
                            self.gpu_counter,
                            PDH_FMT_DOUBLE,
                            &mut buf_size,
                            &mut item_count,
                            Some(items_ptr),
                        );
                        if status2 == ERROR_SUCCESS.0 {
                            let items = std::slice::from_raw_parts(items_ptr, item_count as usize);
                            for item in items {
                                if item.FmtValue.CStatus == ERROR_SUCCESS.0 {
                                    let val = item.FmtValue.Anonymous.doubleValue;
                                    if val.is_finite() && val > gpu_max {
                                        gpu_max = val;
                                    }
                                }
                            }
                        }
                    }
                }

                // 2. PhysicalDisk(_Total)\% Disk Time
                let mut disk_val: f64 = 0.0;
                if self.disk_counter != 0 {
                    let mut val = PDH_FMT_COUNTERVALUE::default();
                    let status = PdhGetFormattedCounterValue(
                        self.disk_counter,
                        PDH_FMT_DOUBLE,
                        None,
                        &mut val,
                    );
                    if status == ERROR_SUCCESS.0 && val.CStatus == ERROR_SUCCESS.0 {
                        let v = val.Anonymous.doubleValue;
                        if v.is_finite() {
                            disk_val = v;
                        }
                    }
                }

                (
                    gpu_max.clamp(0.0, 100.0) as f32,
                    disk_val.clamp(0.0, 100.0) as f32,
                )
            }
        }
    }

    impl Drop for SystemMonitor {
        fn drop(&mut self) {
            self.close_pdh();
        }
    }
}

#[cfg(not(windows))]
mod stub_sysmon {
    use super::SystemMetrics;

    pub struct SystemMonitor;

    impl SystemMonitor {
        pub fn new() -> Self {
            Self
        }
        pub fn reset_counters(&mut self) {}
        pub fn sample_cpu_and_ram(&mut self) -> (f32, f32) {
            (15.0, 35.0)
        }
        pub fn sample_all(&mut self) -> SystemMetrics {
            SystemMetrics {
                cpu_percent: 15.0,
                gpu_percent: 10.0,
                ram_percent: 35.0,
                disk_percent: 5.0,
            }
        }
    }
}

#[cfg(windows)]
pub use win_sysmon::SystemMonitor;
#[cfg(not(windows))]
pub use stub_sysmon::SystemMonitor;
