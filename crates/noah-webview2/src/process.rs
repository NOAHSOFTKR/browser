//! 프로세스 메모리 측정 (Win32 `GetProcessMemoryInfo`).

use std::mem::size_of;

use noah_core::memory::{ProcessKind, ProcessSample};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_VM_READ,
};

/// `OpenProcess` 로 얻은 핸들을 drop 시 닫는다.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: OpenProcess 가 반환한 유효한 핸들이며 한 번만 닫는다.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn read_counters(process: HANDLE) -> Option<(u64, u64)> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: PROCESS_MEMORY_COUNTERS_EX 는 PROCESS_MEMORY_COUNTERS 와 같은 필드로 시작하는
    // 확장 구조체이고, `cb` 에 실제 버퍼 크기를 넘기므로 API 가 그 범위 안에서만 쓴다.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            process,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            counters.cb,
        )
    };
    ok.as_bool()
        .then_some((counters.WorkingSetSize as u64, counters.PrivateUsage as u64))
}

/// 다른 프로세스의 메모리를 측정한다. 권한 부족 또는 이미 종료된 경우 `None`.
///
/// 샌드박스된 렌더러는 `PROCESS_VM_READ` 접근이 거부될 수 있어
/// `PROCESS_QUERY_LIMITED_INFORMATION` 만으로 다시 시도한다.
pub fn process_sample(pid: u32, kind: ProcessKind) -> Option<ProcessSample> {
    // SAFETY: OpenProcess 는 실패 시 Err 를 반환하며, 성공한 핸들은 OwnedHandle 이 닫는다.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        )
        .or_else(|_| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid))
    }
    .ok()?;
    let handle = OwnedHandle(handle);
    let (working_set, private_bytes) = read_counters(handle.0)?;
    Some(ProcessSample {
        pid,
        kind,
        private_bytes,
        working_set,
    })
}

/// 이 앱 프로세스의 메모리.
pub fn own_process_sample() -> Option<ProcessSample> {
    // SAFETY: GetCurrentProcess 는 닫을 필요가 없는 의사 핸들을 반환한다.
    let (process, pid) = unsafe { (GetCurrentProcess(), GetCurrentProcessId()) };
    let (working_set, private_bytes) = read_counters(process)?;
    Some(ProcessSample {
        pid,
        kind: ProcessKind::App,
        private_bytes,
        working_set,
    })
}
