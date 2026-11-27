//! 탭 생명주기 상태 머신.
//!
//! ```text
//!            activate                suspend
//!   ACTIVE <──────────── IDLE ───────────────> SUSPENDED
//!     │   ────────────>   ▲  <─────────────────    │
//!     │    deactivate     │      resume            │
//!     │                   │ restore (background)   │ unload
//!     │                   │                        ▼
//!     │                 UNLOADED <──────────────── │
//!     │                   │  (IDLE 에서도 unload 가능)
//!     ▼                   ▼
//!   CLOSED (종단 상태, 어떤 상태에서든 진입 가능)
//! ```
//!
//! - ACTIVE 에서 바로 SUSPENDED/UNLOADED 로 갈 수 없다. WebView2 의 `TrySuspend` 는
//!   보이지 않는 WebView 에만 동작하므로, 먼저 IDLE(숨김)로 내려야 한다.
//! - SUSPENDED/UNLOADED → ACTIVE 는 각각 "재개 후 표시", "엔진 재생성 후 표시"이다.
//!
//! 전환 결과로 [`EngineAction`] 을 돌려주어, 상위 계층이 엔진에 무엇을 해야 하는지
//! 상태 머신 밖에서 다시 추론하지 않도록 한다.

use std::fmt;
use std::time::Instant;

/// 탭 식별자. 프로세스 수명 동안 재사용하지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

impl fmt::Display for TabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tab-{}", self.0)
    }
}

/// 탭 생명주기 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TabState {
    /// 사용자 또는 AI 가 사용 중인 탭 (화면에 표시됨).
    Active,
    /// 표시되지 않지만 렌더러가 실행 중인 탭.
    Idle,
    /// 렌더러 활동을 일시 중지한 탭 (WebView2 `TrySuspend`). DOM/JS 상태는 유지된다.
    Suspended,
    /// 엔진 인스턴스를 해제하고 복원 정보(URL, 제목)만 보관한 탭.
    Unloaded,
    /// 완전히 종료된 탭. 종단 상태.
    Closed,
}

impl TabState {
    pub fn as_str(self) -> &'static str {
        match self {
            TabState::Active => "ACTIVE",
            TabState::Idle => "IDLE",
            TabState::Suspended => "SUSPENDED",
            TabState::Unloaded => "UNLOADED",
            TabState::Closed => "CLOSED",
        }
    }

    /// 이 상태에서 엔진 인스턴스(WebView)가 존재해야 하는가.
    pub fn has_engine(self) -> bool {
        matches!(
            self,
            TabState::Active | TabState::Idle | TabState::Suspended
        )
    }
}

impl fmt::Display for TabState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 상태 전환을 요청한 주체.
///
/// 자동 정책(`Policy`)과 AI(`Ai`)는 보호 조건을 위반하는 절전/언로드/종료를 할 수 없다.
/// 사용자(`User`)의 명시적 요청은 허용하되, 데이터 손실 가능성이 있으면
/// UI 계층에서 확인 절차를 거쳐야 한다 ([`Protection::unload_risk`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionCause {
    User,
    Ai,
    Policy,
}

/// 자동 절전/언로드로부터 탭을 보호하는 조건.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Protection {
    /// 입력 중인 폼이 있음 (언로드 시 입력 내용 손실).
    pub form_input: bool,
    /// 진행 중인 다운로드가 있음.
    pub downloading: bool,
    /// 오디오/미디어 재생 중.
    pub media_playing: bool,
    /// 활성 AI 작업이 이 탭을 사용 중.
    pub ai_task: bool,
    /// 사용자가 절전 예외로 지정함.
    pub exempt: bool,
}

/// 보호 조건 위반 사유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionReason {
    FormInput,
    Downloading,
    MediaPlaying,
    AiTask,
    Exempt,
}

impl ProtectionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ProtectionReason::FormInput => "입력 중인 폼",
            ProtectionReason::Downloading => "진행 중인 다운로드",
            ProtectionReason::MediaPlaying => "미디어 재생",
            ProtectionReason::AiTask => "활성 AI 작업",
            ProtectionReason::Exempt => "절전 예외 탭",
        }
    }
}

impl Protection {
    /// 절전(SUSPENDED)을 막는 사유. 절전은 DOM/JS 상태를 보존하므로
    /// 폼 입력과 다운로드(브라우저 프로세스에서 진행)는 절전을 막지 않는다.
    pub fn blocks_suspend(&self) -> Option<ProtectionReason> {
        if self.exempt {
            Some(ProtectionReason::Exempt)
        } else if self.ai_task {
            Some(ProtectionReason::AiTask)
        } else if self.media_playing {
            Some(ProtectionReason::MediaPlaying)
        } else {
            None
        }
    }

    /// 언로드(UNLOADED)를 막는 사유. 언로드는 페이지 상태를 버리므로 가장 보수적으로 판단한다.
    pub fn blocks_unload(&self) -> Option<ProtectionReason> {
        if let Some(reason) = self.blocks_suspend() {
            Some(reason)
        } else if self.form_input {
            Some(ProtectionReason::FormInput)
        } else if self.downloading {
            Some(ProtectionReason::Downloading)
        } else {
            None
        }
    }

    /// 사용자가 직접 언로드/종료할 때 확인이 필요한 데이터 손실 위험.
    pub fn unload_risk(&self) -> Option<ProtectionReason> {
        if self.form_input {
            Some(ProtectionReason::FormInput)
        } else if self.downloading {
            Some(ProtectionReason::Downloading)
        } else if self.ai_task {
            Some(ProtectionReason::AiTask)
        } else {
            None
        }
    }
}

/// 상태 전환에 따라 엔진 계층이 수행해야 할 동작.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineAction {
    /// 아무 것도 하지 않음 (동일 상태 요청 등).
    None,
    /// 숨김 → 표시 (IDLE → ACTIVE).
    Show,
    /// 표시 → 숨김 (ACTIVE → IDLE).
    Hide,
    /// 숨겨진 WebView 렌더러 일시 중지 (IDLE → SUSPENDED).
    Suspend,
    /// 일시 중지 해제 후 숨김 유지 (SUSPENDED → IDLE).
    Resume,
    /// 일시 중지 해제 후 표시 (SUSPENDED → ACTIVE).
    ResumeAndShow,
    /// 엔진 인스턴스 해제, 복원 정보만 유지 (→ UNLOADED).
    Release,
    /// 엔진 재생성 후 저장된 URL 로 이동, 숨김 상태 (UNLOADED → IDLE).
    Recreate,
    /// 엔진 재생성 후 표시 (UNLOADED → ACTIVE).
    RecreateAndShow,
    /// 엔진 인스턴스 파기 (→ CLOSED).
    Destroy,
}

/// 상태 전환 실패.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
    /// 상태 머신에 정의되지 않은 전환.
    Invalid { from: TabState, to: TabState },
    /// 보호 조건 때문에 거부됨.
    Protected {
        to: TabState,
        reason: ProtectionReason,
    },
    /// 해당 주체에게 허용되지 않은 전환 (예: 정책에 의한 탭 종료).
    NotAllowed {
        to: TabState,
        cause: TransitionCause,
    },
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransitionError::Invalid { from, to } => {
                write!(f, "허용되지 않는 탭 상태 전환: {from} → {to}")
            }
            TransitionError::Protected { to, reason } => {
                write!(
                    f,
                    "{}(으)로 보호된 탭은 {to} 상태로 전환할 수 없습니다",
                    reason.as_str()
                )
            }
            TransitionError::NotAllowed { to, cause } => {
                write!(f, "{cause:?} 주체는 탭을 {to} 상태로 전환할 수 없습니다")
            }
        }
    }
}

impl std::error::Error for TransitionError {}

/// 하나의 탭. 엔진 인스턴스는 보관하지 않는다 (엔진 계층이 [`TabId`] 로 관리).
///
/// `url`/`title` 은 언로드 후 복원에 쓰이는 복원 정보이기도 하다.
/// 복원 범위: URL 과 제목만 복원된다. 스크롤 위치, 폼 입력값, JavaScript 실행 상태,
/// `sessionStorage` 와 뒤로/앞으로 기록은 복원되지 않는다.
/// 쿠키와 `localStorage` 는 프로필(User Data Folder)에 남으므로, 영속 쿠키 기반 로그인은
/// 보통 유지되지만 세션 쿠키는 브라우저 프로세스가 재시작되면 사라질 수 있다.
#[derive(Debug, Clone)]
pub struct Tab {
    id: TabId,
    state: TabState,
    url: String,
    title: String,
    last_used: Instant,
    protection: Protection,
}

impl Tab {
    pub fn new(id: TabId, url: impl Into<String>, now: Instant) -> Self {
        Self {
            id,
            state: TabState::Idle,
            url: url.into(),
            title: String::new(),
            last_used: now,
            protection: Protection::default(),
        }
    }

    /// 이전 세션에서 되살린 탭. 엔진 없이(UNLOADED) 시작하므로 메모리를 쓰지 않고,
    /// 선택되면 저장된 URL 을 새로 불러온다 (언로드된 탭의 복원과 같은 경로).
    pub fn restored(
        id: TabId,
        url: impl Into<String>,
        title: impl Into<String>,
        now: Instant,
    ) -> Self {
        Self {
            state: TabState::Unloaded,
            title: title.into(),
            ..Self::new(id, url, now)
        }
    }

    pub fn id(&self) -> TabId {
        self.id
    }

    pub fn state(&self) -> TabState {
        self.state
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// 표시용 제목. 제목이 없으면 URL, URL 도 없으면 "새 탭".
    pub fn display_title(&self) -> &str {
        if !self.title.trim().is_empty() {
            &self.title
        } else if !self.url.is_empty() && self.url != "about:blank" {
            &self.url
        } else {
            "새 탭"
        }
    }

    pub fn last_used(&self) -> Instant {
        self.last_used
    }

    pub fn protection(&self) -> Protection {
        self.protection
    }

    pub fn protection_mut(&mut self) -> &mut Protection {
        &mut self.protection
    }

    pub fn set_url(&mut self, url: impl Into<String>) {
        self.url = url.into();
    }

    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    /// 사용자 또는 AI 가 탭을 사용했음을 기록한다.
    pub fn touch(&mut self, now: Instant) {
        if now > self.last_used {
            self.last_used = now;
        }
    }

    /// 다음 상태로 전환할 때 필요한 엔진 동작을 계산한다. 상태는 바꾸지 않는다.
    pub fn plan_transition(
        &self,
        to: TabState,
        cause: TransitionCause,
    ) -> Result<EngineAction, TransitionError> {
        use EngineAction as A;
        use TabState as S;

        let from = self.state;
        if from == to {
            return Ok(A::None);
        }

        // 주체별 제한
        match (to, cause) {
            (S::Closed, TransitionCause::Policy) => {
                return Err(TransitionError::NotAllowed { to, cause });
            }
            (S::Closed, TransitionCause::Ai) => {
                if let Some(reason) = self.protection.unload_risk() {
                    return Err(TransitionError::Protected { to, reason });
                }
            }
            (S::Suspended, TransitionCause::Ai | TransitionCause::Policy) => {
                if let Some(reason) = self.protection.blocks_suspend() {
                    return Err(TransitionError::Protected { to, reason });
                }
            }
            (S::Unloaded, TransitionCause::Ai | TransitionCause::Policy) => {
                if let Some(reason) = self.protection.blocks_unload() {
                    return Err(TransitionError::Protected { to, reason });
                }
            }
            _ => {}
        }

        let action = match (from, to) {
            (S::Closed, _) => return Err(TransitionError::Invalid { from, to }),
            (_, S::Closed) => {
                if from.has_engine() {
                    A::Destroy
                } else {
                    A::None
                }
            }
            (S::Idle, S::Active) => A::Show,
            (S::Active, S::Idle) => A::Hide,
            (S::Idle, S::Suspended) => A::Suspend,
            (S::Suspended, S::Idle) => A::Resume,
            (S::Suspended, S::Active) => A::ResumeAndShow,
            (S::Idle | S::Suspended, S::Unloaded) => A::Release,
            (S::Unloaded, S::Idle) => A::Recreate,
            (S::Unloaded, S::Active) => A::RecreateAndShow,
            _ => return Err(TransitionError::Invalid { from, to }),
        };
        Ok(action)
    }

    /// 상태를 전환하고 필요한 엔진 동작을 반환한다.
    /// ACTIVE 로 전환하면 마지막 사용 시각을 갱신한다.
    /// 활성 탭 단일성 등 목록 불변식은 [`crate::TabManager`] 가 지키므로 크레이트 밖에 공개하지 않는다.
    pub(crate) fn transition(
        &mut self,
        to: TabState,
        cause: TransitionCause,
        now: Instant,
    ) -> Result<EngineAction, TransitionError> {
        let action = self.plan_transition(to, cause)?;
        if to == TabState::Active {
            self.touch(now);
        } else if self.state == TabState::Active {
            // 화면에서 내려가는 시점까지 사용 중이었던 것으로 본다.
            self.touch(now);
        }
        self.state = to;
        Ok(action)
    }

    /// 엔진 프로세스가 끝나 이 탭의 엔진 인스턴스가 사라졌다.
    /// 페이지 상태는 이미 잃었으므로 보호 조건과 상관없이 백그라운드 탭(IDLE/SUSPENDED)은 UNLOADED 가 되고
    /// (선택될 때 저장된 URL 을 다시 불러옴), 엔진에서 얻은 보호 조건(폼 입력, 다운로드, 미디어 재생)은 지운다.
    /// 활성 탭은 ACTIVE 를 유지한다 (앱이 엔진을 다시 만든다). AI 작업과 예외 지정은 엔진과 무관하므로 유지한다.
    pub(crate) fn engine_lost(&mut self) {
        if matches!(self.state, TabState::Idle | TabState::Suspended) {
            self.state = TabState::Unloaded;
        }
        self.protection.form_input = false;
        self.protection.downloading = false;
        self.protection.media_playing = false;
    }

    /// 엔진 측 작업(예: `TrySuspend`)이 실패했을 때 이전 상태로 되돌린다.
    /// 상태 머신 규칙을 우회하므로 [`crate::TabManager::revert_state`] 를 통해서만 사용한다.
    pub(crate) fn revert_state(&mut self, state: TabState) {
        if self.state != TabState::Closed {
            self.state = state;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn tab_in(state: TabState) -> Tab {
        let mut tab = Tab::new(TabId(1), "https://example.com/", Instant::now());
        tab.state = state;
        tab
    }

    const ALL: [TabState; 5] = [
        TabState::Active,
        TabState::Idle,
        TabState::Suspended,
        TabState::Unloaded,
        TabState::Closed,
    ];

    #[test]
    fn new_tab_starts_idle() {
        let tab = Tab::new(TabId(7), "about:blank", Instant::now());
        assert_eq!(tab.state(), TabState::Idle);
        assert_eq!(tab.display_title(), "새 탭");
    }

    #[test]
    fn transition_table_for_user() {
        use EngineAction as A;
        use TabState as S;
        let expected: &[(S, S, Option<A>)] = &[
            (S::Active, S::Active, Some(A::None)),
            (S::Active, S::Idle, Some(A::Hide)),
            (S::Active, S::Suspended, None),
            (S::Active, S::Unloaded, None),
            (S::Active, S::Closed, Some(A::Destroy)),
            (S::Idle, S::Active, Some(A::Show)),
            (S::Idle, S::Suspended, Some(A::Suspend)),
            (S::Idle, S::Unloaded, Some(A::Release)),
            (S::Idle, S::Closed, Some(A::Destroy)),
            (S::Suspended, S::Active, Some(A::ResumeAndShow)),
            (S::Suspended, S::Idle, Some(A::Resume)),
            (S::Suspended, S::Unloaded, Some(A::Release)),
            (S::Suspended, S::Closed, Some(A::Destroy)),
            (S::Unloaded, S::Active, Some(A::RecreateAndShow)),
            (S::Unloaded, S::Idle, Some(A::Recreate)),
            (S::Unloaded, S::Suspended, None),
            (S::Unloaded, S::Closed, Some(A::None)),
        ];
        for &(from, to, want) in expected {
            let got = tab_in(from).plan_transition(to, TransitionCause::User).ok();
            assert_eq!(got, want, "{from} -> {to}");
        }
    }

    #[test]
    fn closed_is_terminal() {
        for to in ALL {
            if to == TabState::Closed {
                continue;
            }
            let err = tab_in(TabState::Closed)
                .plan_transition(to, TransitionCause::User)
                .unwrap_err();
            assert_eq!(
                err,
                TransitionError::Invalid {
                    from: TabState::Closed,
                    to
                }
            );
        }
    }

    #[test]
    fn policy_cannot_close() {
        let err = tab_in(TabState::Idle)
            .plan_transition(TabState::Closed, TransitionCause::Policy)
            .unwrap_err();
        assert!(matches!(err, TransitionError::NotAllowed { .. }));
    }

    #[test]
    fn protections_block_policy_and_ai_but_not_user() {
        let cases = [
            (
                Protection {
                    media_playing: true,
                    ..Default::default()
                },
                true,
                true,
            ),
            (
                Protection {
                    exempt: true,
                    ..Default::default()
                },
                true,
                true,
            ),
            (
                Protection {
                    ai_task: true,
                    ..Default::default()
                },
                true,
                true,
            ),
            // 폼 입력/다운로드는 절전은 허용, 언로드는 차단
            (
                Protection {
                    form_input: true,
                    ..Default::default()
                },
                false,
                true,
            ),
            (
                Protection {
                    downloading: true,
                    ..Default::default()
                },
                false,
                true,
            ),
            (Protection::default(), false, false),
        ];
        for (protection, blocks_suspend, blocks_unload) in cases {
            for cause in [TransitionCause::Policy, TransitionCause::Ai] {
                let mut tab = tab_in(TabState::Idle);
                *tab.protection_mut() = protection;
                assert_eq!(
                    tab.plan_transition(TabState::Suspended, cause).is_err(),
                    blocks_suspend,
                    "{protection:?} {cause:?} suspend"
                );
                assert_eq!(
                    tab.plan_transition(TabState::Unloaded, cause).is_err(),
                    blocks_unload,
                    "{protection:?} {cause:?} unload"
                );
            }
            let mut tab = tab_in(TabState::Idle);
            *tab.protection_mut() = protection;
            assert!(tab
                .plan_transition(TabState::Suspended, TransitionCause::User)
                .is_ok());
            assert!(tab
                .plan_transition(TabState::Unloaded, TransitionCause::User)
                .is_ok());
        }
    }

    #[test]
    fn ai_cannot_close_tab_with_unsaved_input() {
        let mut tab = tab_in(TabState::Idle);
        tab.protection_mut().form_input = true;
        assert!(matches!(
            tab.plan_transition(TabState::Closed, TransitionCause::Ai),
            Err(TransitionError::Protected {
                reason: ProtectionReason::FormInput,
                ..
            })
        ));
        assert_eq!(
            tab.plan_transition(TabState::Closed, TransitionCause::User),
            Ok(EngineAction::Destroy)
        );
    }

    #[test]
    fn transition_updates_state_and_last_used() {
        let t0 = Instant::now();
        let mut tab = Tab::new(TabId(1), "about:blank", t0);
        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(
            tab.transition(TabState::Active, TransitionCause::User, t1),
            Ok(EngineAction::Show)
        );
        assert_eq!(tab.state(), TabState::Active);
        assert_eq!(tab.last_used(), t1);

        let t2 = t1 + Duration::from_secs(5);
        assert_eq!(
            tab.transition(TabState::Idle, TransitionCause::User, t2),
            Ok(EngineAction::Hide)
        );
        assert_eq!(tab.last_used(), t2);

        // 숨김 상태에서의 전환은 사용 시각을 갱신하지 않는다.
        let t3 = t2 + Duration::from_secs(60);
        tab.transition(TabState::Suspended, TransitionCause::Policy, t3)
            .unwrap();
        assert_eq!(tab.last_used(), t2);
    }

    #[test]
    fn failed_transition_keeps_state() {
        let mut tab = tab_in(TabState::Active);
        let before = tab.last_used();
        assert!(tab
            .transition(
                TabState::Suspended,
                TransitionCause::User,
                before + Duration::from_secs(1)
            )
            .is_err());
        assert_eq!(tab.state(), TabState::Active);
        assert_eq!(tab.last_used(), before);
    }

    #[test]
    fn revert_does_not_resurrect_closed_tab() {
        let mut tab = tab_in(TabState::Closed);
        tab.revert_state(TabState::Idle);
        assert_eq!(tab.state(), TabState::Closed);

        let mut tab = tab_in(TabState::Suspended);
        tab.revert_state(TabState::Idle);
        assert_eq!(tab.state(), TabState::Idle);
    }

    #[test]
    fn has_engine_matches_states() {
        assert!(TabState::Active.has_engine());
        assert!(TabState::Idle.has_engine());
        assert!(TabState::Suspended.has_engine());
        assert!(!TabState::Unloaded.has_engine());
        assert!(!TabState::Closed.has_engine());
    }
}
