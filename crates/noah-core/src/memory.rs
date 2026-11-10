//! 프로세스별 메모리 샘플 집계.
//!
//! 측정 지표:
//! - **Private Bytes** (`PrivateUsage`): 프로세스 전용 커밋 메모리. 공유 페이지를 포함하지 않으므로
//!   여러 프로세스를 합산할 때 중복 집계가 적다. 합계 표시는 이 값을 기준으로 한다.
//! - **Working Set**: 현재 물리 메모리에 올라온 페이지. 공유 DLL/공유 메모리 페이지가
//!   프로세스마다 각각 집계되므로, **프로세스별 Working Set 을 합산하면 실제 사용량보다 커진다.**
//!   참고용으로만 함께 보고한다.
//!
//! Rust Core 와 GUI 는 같은 프로세스에서 실행되므로 OS 수준에서 둘을 분리 측정할 수 없다.
//! 따라서 "앱 프로세스" 하나로 보고한다.

use std::fmt::Write as _;

/// 측정 대상 프로세스 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProcessKind {
    /// 이 애플리케이션 프로세스 (Rust Core + Win32 GUI).
    App,
    /// WebView2 브라우저(메인) 프로세스.
    Browser,
    /// WebView2 렌더러 프로세스.
    Renderer,
    /// WebView2 GPU 프로세스.
    Gpu,
    /// WebView2 유틸리티 프로세스 (네트워크, 오디오 등).
    Utility,
    /// 그 밖의 WebView2 프로세스 (샌드박스 헬퍼, 플러그인 등).
    Other,
}

impl ProcessKind {
    pub fn label(self) -> &'static str {
        match self {
            ProcessKind::App => "앱",
            ProcessKind::Browser => "브라우저",
            ProcessKind::Renderer => "렌더러",
            ProcessKind::Gpu => "GPU",
            ProcessKind::Utility => "유틸리티",
            ProcessKind::Other => "기타",
        }
    }
}

/// 한 프로세스의 메모리 샘플 (바이트).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessSample {
    pub pid: u32,
    pub kind: ProcessKind,
    pub private_bytes: u64,
    pub working_set: u64,
}

/// 종류별 합계.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindTotal {
    pub kind: ProcessKind,
    pub processes: usize,
    pub private_bytes: u64,
    pub working_set: u64,
}

/// 메모리 보고서.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryReport {
    /// 종류별 합계 (`ProcessKind` 순서로 정렬, 프로세스가 없는 종류는 제외).
    pub by_kind: Vec<KindTotal>,
    /// 측정에 실패한 프로세스 수 (권한 부족, 이미 종료 등).
    pub unreadable: usize,
}

impl MemoryReport {
    /// 샘플을 집계한다. 같은 PID 가 여러 번 들어오면 첫 샘플만 사용한다.
    pub fn from_samples(samples: &[ProcessSample], unreadable: usize) -> Self {
        let mut seen: Vec<u32> = Vec::with_capacity(samples.len());
        let mut by_kind: Vec<KindTotal> = Vec::new();
        for s in samples {
            if seen.contains(&s.pid) {
                continue;
            }
            seen.push(s.pid);
            match by_kind.iter_mut().find(|k| k.kind == s.kind) {
                Some(k) => {
                    k.processes += 1;
                    k.private_bytes = k.private_bytes.saturating_add(s.private_bytes);
                    k.working_set = k.working_set.saturating_add(s.working_set);
                }
                None => by_kind.push(KindTotal {
                    kind: s.kind,
                    processes: 1,
                    private_bytes: s.private_bytes,
                    working_set: s.working_set,
                }),
            }
        }
        by_kind.sort_by_key(|k| k.kind);
        Self {
            by_kind,
            unreadable,
        }
    }

    pub fn kind(&self, kind: ProcessKind) -> Option<&KindTotal> {
        self.by_kind.iter().find(|k| k.kind == kind)
    }

    /// 앱 프로세스 Private Bytes.
    pub fn app_private(&self) -> u64 {
        self.kind(ProcessKind::App).map_or(0, |k| k.private_bytes)
    }

    /// WebView2 관련 프로세스 Private Bytes 합계.
    pub fn webview_private(&self) -> u64 {
        self.by_kind
            .iter()
            .filter(|k| k.kind != ProcessKind::App)
            .fold(0u64, |acc, k| acc.saturating_add(k.private_bytes))
    }

    pub fn webview_processes(&self) -> usize {
        self.by_kind
            .iter()
            .filter(|k| k.kind != ProcessKind::App)
            .map(|k| k.processes)
            .sum()
    }

    /// 전체 Private Bytes 합계.
    pub fn total_private(&self) -> u64 {
        self.app_private().saturating_add(self.webview_private())
    }

    /// 전체 Working Set 합계 (공유 페이지 중복 집계로 과대 계상됨).
    pub fn total_working_set(&self) -> u64 {
        self.by_kind
            .iter()
            .fold(0u64, |acc, k| acc.saturating_add(k.working_set))
    }

    /// 상태 표시줄용 한 줄 요약.
    pub fn summary_line(&self) -> String {
        let mut s = format!(
            "메모리(Private) 합계 {} · 앱 {} · WebView2 {} ({}개 프로세스)",
            format_bytes(self.total_private()),
            format_bytes(self.app_private()),
            format_bytes(self.webview_private()),
            self.webview_processes(),
        );
        if self.unreadable > 0 {
            let _ = write!(s, " · 측정 실패 {}", self.unreadable);
        }
        s
    }

    /// 상세 내역 (여러 줄).
    pub fn detail_text(&self) -> String {
        let mut s = String::new();
        for k in &self.by_kind {
            let _ = writeln!(
                s,
                "{:<8} {:>2}개  Private {:>10}  WorkingSet {:>10}",
                k.kind.label(),
                k.processes,
                format_bytes(k.private_bytes),
                format_bytes(k.working_set),
            );
        }
        let _ = writeln!(s, "합계 Private {}", format_bytes(self.total_private()));
        let _ = writeln!(
            s,
            "합계 WorkingSet {} (공유 페이지가 프로세스마다 중복 집계되어 실제보다 큼)",
            format_bytes(self.total_working_set())
        );
        s
    }
}

/// 바이트를 사람이 읽기 쉬운 단위로 표시한다 (1024 기준).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    fn s(pid: u32, kind: ProcessKind, private_mb: u64, ws_mb: u64) -> ProcessSample {
        ProcessSample {
            pid,
            kind,
            private_bytes: private_mb * MB,
            working_set: ws_mb * MB,
        }
    }

    #[test]
    fn aggregates_by_kind_and_dedups_pids() {
        let samples = [
            s(10, ProcessKind::App, 20, 40),
            s(11, ProcessKind::Browser, 30, 60),
            s(12, ProcessKind::Renderer, 50, 90),
            s(13, ProcessKind::Renderer, 70, 110),
            s(13, ProcessKind::Renderer, 70, 110), // 중복 PID
            s(14, ProcessKind::Gpu, 25, 45),
        ];
        let r = MemoryReport::from_samples(&samples, 1);
        assert_eq!(r.app_private(), 20 * MB);
        assert_eq!(r.webview_private(), (30 + 50 + 70 + 25) * MB);
        assert_eq!(r.total_private(), (20 + 30 + 50 + 70 + 25) * MB);
        assert_eq!(r.total_working_set(), (40 + 60 + 90 + 110 + 45) * MB);
        assert_eq!(r.webview_processes(), 4);
        let renderer = r.kind(ProcessKind::Renderer).unwrap();
        assert_eq!(renderer.processes, 2);
        assert_eq!(r.by_kind.first().unwrap().kind, ProcessKind::App);
        assert_eq!(r.unreadable, 1);
        assert!(r.summary_line().contains("측정 실패 1"));
    }

    #[test]
    fn empty_report() {
        let r = MemoryReport::from_samples(&[], 0);
        assert_eq!(r.total_private(), 0);
        assert_eq!(r.webview_processes(), 0);
        assert!(!r.summary_line().contains("측정 실패"));
    }

    #[test]
    fn saturating_sum_does_not_overflow() {
        let samples = [
            ProcessSample {
                pid: 1,
                kind: ProcessKind::Renderer,
                private_bytes: u64::MAX,
                working_set: 1,
            },
            ProcessSample {
                pid: 2,
                kind: ProcessKind::Renderer,
                private_bytes: 10,
                working_set: 1,
            },
        ];
        let r = MemoryReport::from_samples(&samples, 0);
        assert_eq!(r.webview_private(), u64::MAX);
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(15 * MB + MB / 2), "15.5 MB");
        assert_eq!(format_bytes(3 * 1024 * MB), "3.00 GB");
    }
}
