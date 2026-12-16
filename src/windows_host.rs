//! Native Windows host queries shared by the dashboard and diagnostics.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE,
    PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFilesX64, SHGetKnownFolderPath};

pub(crate) fn nvml_library_paths() -> impl Iterator<Item = PathBuf> {
    // NVIDIA's DCH and standard driver locations, in that order. Resolve them
    // through Windows so a DLL beside the executable or on PATH is never used.
    [
        system_directory().map(|directory| directory.join("nvml.dll")),
        program_files().map(|directory| directory.join("NVIDIA Corporation/NVSMI/nvml.dll")),
    ]
    .into_iter()
    .flatten()
}

fn system_directory() -> Option<PathBuf> {
    let mut buffer = vec![0; 260];
    loop {
        // SAFETY: the buffer contains the advertised number of writable u16s.
        let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if len == 0 {
            return None;
        }
        if len < buffer.len() {
            return Some(OsString::from_wide(&buffer[..len]).into());
        }
        buffer.resize(len + 1, 0);
    }
}

fn program_files() -> Option<PathBuf> {
    let mut path = null_mut();
    // SAFETY: the folder ID and output pointer are valid, and a null token
    // requests the current user's known folder.
    let result =
        unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFilesX64, 0, null_mut(), &mut path) };
    let directory = if result >= 0 && !path.is_null() {
        // SAFETY: Windows returns a NUL-terminated UTF-16 allocation on success.
        let len = unsafe { (0..).find(|&index| *path.add(index) == 0).unwrap() };
        let wide = unsafe { std::slice::from_raw_parts(path, len) };
        Some(OsString::from_wide(wide).into())
    } else {
        None
    };
    // SAFETY: the API allocates this pointer with the COM allocator. Null is allowed.
    unsafe { CoTaskMemFree(path.cast()) };
    directory
}

pub(crate) fn process_thread_counts() -> HashMap<u32, usize> {
    let mut counts = HashMap::new();
    for_each_process(|entry| {
        counts.insert(entry.th32ProcessID, entry.cntThreads as usize);
    });
    counts
}

pub(crate) fn process_ids_named(matches: impl Fn(&str) -> bool) -> Vec<u32> {
    let mut ids = Vec::new();
    for_each_process(|entry| {
        let name = entry
            .szExeFile
            .split(|&unit| unit == 0)
            .next()
            .unwrap_or_default();
        if matches(&String::from_utf16_lossy(name)) {
            ids.push(entry.th32ProcessID);
        }
    });
    ids
}

fn for_each_process(mut visit: impl FnMut(&PROCESSENTRY32W)) {
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: TH32CS_SNAPPROCESS ignores the PID and returns a snapshot handle.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: both calls receive the open handle and a writable, sized entry.
    unsafe {
        let mut present = Process32FirstW(snapshot, &mut entry);
        while present != 0 {
            visit(&entry);
            present = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
}

/// Process creation time in 100 ns ticks. Compare it only with another
/// snapshot from this host, since its epoch differs from Linux `/proc`.
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    // SAFETY: request a non-inheritable handle with query-only access.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: the process handle is open and all four output pointers are valid.
    let read =
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    // SAFETY: this function owns the process handle; close it exactly once.
    unsafe { CloseHandle(handle) };
    (read != 0)
        .then_some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// `PDH_FMT_NOCAP100`: `% Processor Performance` exceeds 100 under turbo.
const PDH_FMT_NOCAP100: u32 = 0x0000_8000;

/// Live CPU clock via the PDH `Processor Information(_Total)` counters.
///
/// English counter paths are used so localized Windows (e.g. German) resolves
/// them too. `% Processor Performance` is a rate counter: the first sample
/// after [`open`](Self::open) has no baseline and yields `None`.
pub(crate) struct CpuFrequencyCounter {
    query: PDH_HQUERY,
    performance: PDH_HCOUNTER,
    base_frequency: PDH_HCOUNTER,
}

// SAFETY: PDH query and counter handles are plain handles owned exclusively by
// this value; PDH calls on one query from one thread at a time are allowed.
unsafe impl Send for CpuFrequencyCounter {}

impl CpuFrequencyCounter {
    pub(crate) fn open() -> Option<Self> {
        let mut query: PDH_HQUERY = null_mut();
        if unsafe { PdhOpenQueryW(null(), 0, &mut query) } != 0 {
            return None;
        }
        // Owned from here on, so every early return closes the query.
        let mut counter = Self {
            query,
            performance: null_mut(),
            base_frequency: null_mut(),
        };
        counter.performance =
            counter.add(r"\Processor Information(_Total)\% Processor Performance")?;
        counter.base_frequency =
            counter.add(r"\Processor Information(_Total)\Processor Frequency")?;
        // Baseline for the rate counter; its value is read on the next sample.
        (unsafe { PdhCollectQueryData(counter.query) } == 0).then_some(counter)
    }

    fn add(&self, path: &str) -> Option<PDH_HCOUNTER> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut handle: PDH_HCOUNTER = null_mut();
        (unsafe { PdhAddEnglishCounterW(self.query, wide.as_ptr(), 0, &mut handle) } == 0)
            .then_some(handle)
    }

    /// Effective clock in MHz since the previous sample, `None` when PDH has
    /// no valid value (first sample, counter unavailable).
    pub(crate) fn sample_mhz(&mut self) -> Option<f64> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let performance = read_double(self.performance, PDH_FMT_NOCAP100)?;
        let base = read_double(self.base_frequency, 0)?;
        crate::cpu_sensors::effective_frequency_mhz(performance, base)
    }
}

impl Drop for CpuFrequencyCounter {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn read_double(counter: PDH_HCOUNTER, flags: u32) -> Option<f64> {
    let mut value = PDH_FMT_COUNTERVALUE::default();
    let status = unsafe {
        PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE | flags, null_mut(), &mut value)
    };
    let valid = matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA);
    // Every bit pattern is a valid f64, so reading the union is always sound.
    (status == 0 && valid).then_some(unsafe { value.Anonymous.doubleValue })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_in_the_native_snapshot_with_a_stable_start_time() {
        let pid = std::process::id();
        assert!(process_thread_counts()
            .get(&pid)
            .is_some_and(|&count| count > 0));
        let executable = std::env::current_exe().unwrap();
        let name = executable.file_name().unwrap().to_string_lossy();
        assert!(
            process_ids_named(|candidate| candidate.eq_ignore_ascii_case(&name)).contains(&pid)
        );
        let created = process_start_time(pid).unwrap();
        assert_eq!(process_start_time(pid), Some(created));
    }

    #[test]
    fn frequency_counter_reports_a_plausible_clock_when_available() {
        // VM runners (CI) may lack the counters or report 0 % performance;
        // the sampler must then degrade to `None`, never to a fake value.
        let Some(mut counter) = CpuFrequencyCounter::open() else {
            eprintln!("PDH processor counters unavailable on this host");
            return;
        };
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Some(mhz) = counter.sample_mhz() {
            assert!((100.0..20_000.0).contains(&mhz), "implausible {mhz} MHz");
        }
    }
}
