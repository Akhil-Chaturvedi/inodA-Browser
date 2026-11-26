//! Host process-memory sampling (task 0.17).
//!
//! Portable subsystem estimates live in inoda-core and the renderer. This
//! module is only for the optional whole-process Windows working-set values.

#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessMemorySample {
    pub rss_bytes: Option<u64>,
    pub peak_rss_bytes: Option<u64>,
}

#[cfg(windows)]
pub fn sample_process_memory() -> ProcessMemorySample {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: GetCurrentProcess returns a pseudo-handle that must not be
    // closed. The counter struct is zero-initialized, its size is set as
    // required, and it remains alive for the synchronous API call.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ) == 0
        {
            return ProcessMemorySample::default();
        }
        ProcessMemorySample {
            rss_bytes: Some(counters.WorkingSetSize as u64),
            peak_rss_bytes: Some(counters.PeakWorkingSetSize as u64),
        }
    }
}

#[cfg(not(windows))]
pub fn sample_process_memory() -> ProcessMemorySample {
    ProcessMemorySample::default()
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn windows_reports_current_and_peak_working_set() {
        let sample = super::sample_process_memory();
        assert!(sample.rss_bytes.expect("current RSS") > 0);
        assert!(sample.peak_rss_bytes.expect("peak RSS") > 0);
    }
}
