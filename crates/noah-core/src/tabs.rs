//! 탭 목록과 활성 탭 관리.
//!
//! 탭 수는 보통 수십 개 이하이므로 `Vec` 의 선형 탐색으로 충분하다 (순서 유지가 우선).
//! 닫힌 탭은 목록에서 제거한다. 즉 목록 안의 탭은 CLOSED 상태가 아니다.

use std::fmt;
use std::time::{Duration, Instant};

use crate::tab::{EngineAction, Tab, TabId, TabState, TransitionCause, TransitionError};

/// 새 탭을 넣을 위치.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertPosition {
    /// 맨 끝.
    End,
    /// 현재 활성 탭 바로 오른쪽 (활성 탭이 없으면 맨 끝).
    AfterActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabsError {
    NotFound(TabId),
    Transition(TransitionError),
}

impl fmt::Display for TabsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TabsError::NotFound(id) => write!(f, "탭을 찾을 수 없습니다: {id}"),
            TabsError::Transition(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for TabsError {}

impl From<TransitionError> for TabsError {
    fn from(e: TransitionError) -> Self {
        TabsError::Transition(e)
    }
}

/// 탭 활성화 결과. 엔진 계층은 `previous` 와 `action` 을 순서대로 적용한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activation {
    /// 비활성화된 이전 탭과 그 엔진 동작 (보통 `Hide`).
    pub previous: Option<(TabId, EngineAction)>,
    /// 새로 활성화된 탭의 엔진 동작.
    pub action: EngineAction,
}

/// 탭 종료 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closure {
    /// 닫힌 탭의 엔진 동작 (`Destroy` 또는 언로드 상태였다면 `None`).
    pub action: EngineAction,
    /// 활성 탭을 닫아 대신 활성화된 탭과 그 엔진 동작.
    pub activated: Option<(TabId, EngineAction)>,
}

#[derive(Debug, Default)]
pub struct TabManager {
    tabs: Vec<Tab>,
    active: Option<TabId>,
    next_id: u64,
}

impl TabManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    pub fn ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(Tab::id).collect()
    }

    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id() == id)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id() == id)
    }

    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id() == id)
    }

    pub fn id_at(&self, index: usize) -> Option<TabId> {
        self.tabs.get(index).map(Tab::id)
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }

    pub fn active(&self) -> Option<&Tab> {
        self.active.and_then(|id| self.get(id))
    }

    /// 새 탭을 IDLE 상태로 추가한다. 활성화는 [`TabManager::activate`] 로 한다.
    pub fn open(
        &mut self,
        url: impl Into<String>,
        position: InsertPosition,
        now: Instant,
    ) -> TabId {
        self.next_id += 1;
        let id = TabId(self.next_id);
        let tab = Tab::new(id, url, now);
        let index = match position {
            InsertPosition::End => self.tabs.len(),
            InsertPosition::AfterActive => self
                .active
                .and_then(|a| self.index_of(a))
                .map_or(self.tabs.len(), |i| i + 1),
        };
        self.tabs.insert(index, tab);
        id
    }

    /// 이전 세션의 탭을 맨 뒤에 UNLOADED 상태로 추가한다 ([`Tab::restored`]).
    pub fn restore(
        &mut self,
        url: impl Into<String>,
        title: impl Into<String>,
        now: Instant,
    ) -> TabId {
        self.next_id += 1;
        let id = TabId(self.next_id);
        self.tabs.push(Tab::restored(id, url, title, now));
        id
    }

    /// 탭을 활성화한다. 기존 활성 탭은 IDLE 로 내린다.
    pub fn activate(
        &mut self,
        id: TabId,
        cause: TransitionCause,
        now: Instant,
    ) -> Result<Activation, TabsError> {
        let target = self.get(id).ok_or(TabsError::NotFound(id))?;
        if self.active == Some(id) {
            return Ok(Activation {
                previous: None,
                action: EngineAction::None,
            });
        }
        // 대상 전환이 가능한지 먼저 확인하여, 이전 탭만 내려가고 실패하는 상황을 막는다.
        target.plan_transition(TabState::Active, cause)?;

        let mut previous = None;
        if let Some(prev_id) = self.active {
            if let Some(prev) = self.get_mut(prev_id) {
                let action = prev.transition(TabState::Idle, cause, now)?;
                previous = Some((prev_id, action));
            }
        }
        let action = self
            .get_mut(id)
            .ok_or(TabsError::NotFound(id))?
            .transition(TabState::Active, cause, now)?;
        self.active = Some(id);
        Ok(Activation { previous, action })
    }

    /// 탭을 닫는다. 활성 탭이었다면 오른쪽(없으면 왼쪽) 탭을 활성화한다.
    pub fn close(
        &mut self,
        id: TabId,
        cause: TransitionCause,
        now: Instant,
    ) -> Result<Closure, TabsError> {
        let index = self.index_of(id).ok_or(TabsError::NotFound(id))?;
        let action = self.tabs[index].transition(TabState::Closed, cause, now)?;
        self.tabs.remove(index);

        let mut activated = None;
        if self.active == Some(id) {
            self.active = None;
            if !self.tabs.is_empty() {
                let next_index = index.min(self.tabs.len() - 1);
                let next_id = self.tabs[next_index].id();
                // 탭은 이미 제거되었으므로 결과(Closure)를 잃지 않도록 활성화 실패는 전파하지 않는다.
                // (현재 규칙상 IDLE/SUSPENDED/UNLOADED → ACTIVE 는 항상 허용된다.)
                activated = self
                    .activate(next_id, cause, now)
                    .ok()
                    .map(|activation| (next_id, activation.action));
            }
        }
        Ok(Closure { action, activated })
    }

    /// 백그라운드 탭의 상태를 IDLE / SUSPENDED / UNLOADED 사이에서 전환한다 (절전, 재개, 언로드, 복원).
    /// 활성 탭 단일성을 지키기 위해 ACTIVE/CLOSED 로의 전환과 활성 탭의 전환은 거부한다
    /// (각각 [`TabManager::activate`], [`TabManager::close`] 를 쓴다).
    pub fn set_background_state(
        &mut self,
        id: TabId,
        to: TabState,
        cause: TransitionCause,
        now: Instant,
    ) -> Result<EngineAction, TabsError> {
        let is_active = self.active == Some(id);
        let tab = self.get_mut(id).ok_or(TabsError::NotFound(id))?;
        if is_active || matches!(to, TabState::Active | TabState::Closed) {
            return Err(TabsError::Transition(TransitionError::Invalid {
                from: tab.state(),
                to,
            }));
        }
        Ok(tab.transition(to, cause, now)?)
    }

    /// 엔진 작업(예: `TrySuspend`)이 실패했을 때 탭 상태를 되돌린다.
    /// 활성 탭 단일성을 지키기 위해 ACTIVE 로 되돌리거나 활성 탭을 되돌리는 것은 거부한다.
    pub fn revert_state(&mut self, id: TabId, state: TabState) -> Result<(), TabsError> {
        let is_active = self.active == Some(id);
        let tab = self.get_mut(id).ok_or(TabsError::NotFound(id))?;
        if is_active || matches!(state, TabState::Active | TabState::Closed) {
            return Err(TabsError::Transition(TransitionError::Invalid {
                from: tab.state(),
                to: state,
            }));
        }
        tab.revert_state(state);
        Ok(())
    }

    /// 엔진 프로세스가 끝나 모든 탭의 엔진 인스턴스를 잃었을 때 (WebView2 브라우저 프로세스 종료 등).
    /// 백그라운드 탭은 UNLOADED 로 바꾸고 ([`Tab::engine_lost`]), 엔진을 다시 만들어야 하는 활성 탭을 돌려준다.
    pub fn engines_lost(&mut self) -> Option<TabId> {
        for tab in &mut self.tabs {
            tab.engine_lost();
        }
        self.active
    }

    /// 탭을 `to_index` 위치로 옮긴다. 범위를 넘으면 끝으로 옮긴다.
    pub fn move_tab(&mut self, id: TabId, to_index: usize) -> Result<(), TabsError> {
        let from = self.index_of(id).ok_or(TabsError::NotFound(id))?;
        let tab = self.tabs.remove(from);
        let to = to_index.min(self.tabs.len());
        self.tabs.insert(to, tab);
        Ok(())
    }

    /// `id` 기준 `offset` 만큼 떨어진 탭 (양 끝에서 순환).
    pub fn neighbor(&self, id: TabId, offset: isize) -> Option<TabId> {
        let len = self.tabs.len() as isize;
        if len == 0 {
            return None;
        }
        let index = self.index_of(id)? as isize;
        let next = (index + offset).rem_euclid(len) as usize;
        self.id_at(next)
    }

    /// `target` 상태로 전환 가능한 탭 중 `min_idle` 이상 사용되지 않은 탭을
    /// 오래된 순서(LRU)로 돌려준다. 활성 탭과 보호된 탭은 상태 머신 규칙에 따라 제외된다.
    pub fn lru_candidates(
        &self,
        target: TabState,
        cause: TransitionCause,
        min_idle: Duration,
        now: Instant,
    ) -> Vec<TabId> {
        let mut candidates: Vec<&Tab> = self
            .tabs
            .iter()
            .filter(|t| t.state() != target)
            .filter(|t| now.saturating_duration_since(t.last_used()) >= min_idle)
            .filter(|t| t.plan_transition(target, cause).is_ok())
            .collect();
        candidates.sort_by_key(|t| t.last_used());
        candidates.into_iter().map(Tab::id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab::ProtectionReason;

    const USER: TransitionCause = TransitionCause::User;

    fn manager_with(n: usize, now: Instant) -> (TabManager, Vec<TabId>) {
        let mut m = TabManager::new();
        let ids = (0..n)
            .map(|i| m.open(format!("https://example.com/{i}"), InsertPosition::End, now))
            .collect();
        (m, ids)
    }

    #[test]
    fn restored_tabs_start_unloaded_and_recreate_on_activate() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(1, now);
        let r = m.restore("https://restored.example/", "Restored", now);
        assert!(!ids.contains(&r));
        assert_eq!(m.index_of(r), Some(1), "맨 뒤에 추가");
        let tab = m.get(r).unwrap();
        assert_eq!(tab.state(), TabState::Unloaded);
        assert_eq!(tab.url(), "https://restored.example/");
        assert_eq!(tab.display_title(), "Restored");

        let a = m.activate(r, USER, now).unwrap();
        assert_eq!(a.action, EngineAction::RecreateAndShow);
        assert_eq!(m.get(r).unwrap().state(), TabState::Active);
    }

    #[test]
    fn engines_lost_unloads_background_tabs_even_if_protected() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(4, now);
        m.activate(ids[0], USER, now).unwrap();
        m.set_background_state(ids[1], TabState::Suspended, USER, now)
            .unwrap();
        m.set_background_state(ids[3], TabState::Unloaded, USER, now)
            .unwrap();
        // 평소라면 언로드를 막는 보호 조건
        let p = m.get_mut(ids[2]).unwrap().protection_mut();
        p.form_input = true;
        p.downloading = true;
        p.ai_task = true;
        let p = m.get_mut(ids[0]).unwrap().protection_mut();
        p.media_playing = true;

        assert_eq!(m.engines_lost(), Some(ids[0]));
        assert_eq!(m.get(ids[0]).unwrap().state(), TabState::Active);
        for &id in &ids[1..] {
            assert_eq!(m.get(id).unwrap().state(), TabState::Unloaded, "{id}");
        }
        let p = m.get(ids[2]).unwrap().protection();
        assert!(
            !p.form_input && !p.downloading,
            "엔진에서 얻은 보호 조건은 지운다"
        );
        assert!(p.ai_task, "AI 작업 표시는 유지");
        assert!(!m.get(ids[0]).unwrap().protection().media_playing);

        // 활성 탭은 다시 만들 수 있고, 백그라운드 탭은 선택할 때 다시 불러온다
        let a = m.activate(ids[1], USER, now).unwrap();
        assert_eq!(a.action, EngineAction::RecreateAndShow);

        // 활성 탭이 없으면 None
        let mut empty = TabManager::new();
        assert_eq!(empty.engines_lost(), None);
    }

    #[test]
    fn ids_are_unique_and_never_reused() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(3, now);
        m.close(ids[2], USER, now).unwrap();
        let new_id = m.open("about:blank", InsertPosition::End, now);
        assert!(!ids.contains(&new_id));
    }

    #[test]
    fn activate_hides_previous() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(2, now);
        let a = m.activate(ids[0], USER, now).unwrap();
        assert_eq!(
            a,
            Activation {
                previous: None,
                action: EngineAction::Show
            }
        );

        let a = m.activate(ids[1], USER, now).unwrap();
        assert_eq!(a.previous, Some((ids[0], EngineAction::Hide)));
        assert_eq!(a.action, EngineAction::Show);
        assert_eq!(m.get(ids[0]).unwrap().state(), TabState::Idle);
        assert_eq!(m.get(ids[1]).unwrap().state(), TabState::Active);
        assert_eq!(m.active_id(), Some(ids[1]));

        // 이미 활성인 탭
        let a = m.activate(ids[1], USER, now).unwrap();
        assert_eq!(
            a,
            Activation {
                previous: None,
                action: EngineAction::None
            }
        );
    }

    #[test]
    fn activate_unknown_tab_fails_without_side_effects() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(1, now);
        m.activate(ids[0], USER, now).unwrap();
        assert_eq!(
            m.activate(TabId(999), USER, now),
            Err(TabsError::NotFound(TabId(999)))
        );
        assert_eq!(m.active_id(), Some(ids[0]));
        assert_eq!(m.get(ids[0]).unwrap().state(), TabState::Active);
    }

    #[test]
    fn insert_after_active() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(3, now);
        m.activate(ids[0], USER, now).unwrap();
        let new_id = m.open("about:blank", InsertPosition::AfterActive, now);
        assert_eq!(m.index_of(new_id), Some(1));
    }

    #[test]
    fn closing_active_activates_right_then_left() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(3, now);
        m.activate(ids[1], USER, now).unwrap();

        let c = m.close(ids[1], USER, now).unwrap();
        assert_eq!(c.action, EngineAction::Destroy);
        assert_eq!(c.activated, Some((ids[2], EngineAction::Show)));

        let c = m.close(ids[2], USER, now).unwrap();
        assert_eq!(c.activated, Some((ids[0], EngineAction::Show)));

        let c = m.close(ids[0], USER, now).unwrap();
        assert_eq!(c.activated, None);
        assert!(m.is_empty());
        assert_eq!(m.active_id(), None);
    }

    #[test]
    fn closing_background_tab_keeps_active() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(3, now);
        m.activate(ids[0], USER, now).unwrap();
        let c = m.close(ids[2], USER, now).unwrap();
        assert_eq!(c.activated, None);
        assert_eq!(m.active_id(), Some(ids[0]));
    }

    #[test]
    fn closing_unloaded_tab_needs_no_engine_action() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(2, now);
        m.activate(ids[0], USER, now).unwrap();
        m.get_mut(ids[1])
            .unwrap()
            .transition(TabState::Unloaded, USER, now)
            .unwrap();
        assert_eq!(
            m.close(ids[1], USER, now).unwrap().action,
            EngineAction::None
        );
    }

    #[test]
    fn move_tab_reorders_and_clamps() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(3, now);
        m.move_tab(ids[0], 2).unwrap();
        assert_eq!(m.ids(), vec![ids[1], ids[2], ids[0]]);
        m.move_tab(ids[0], 0).unwrap();
        assert_eq!(m.ids(), vec![ids[0], ids[1], ids[2]]);
        m.move_tab(ids[1], 100).unwrap();
        assert_eq!(m.ids(), vec![ids[0], ids[2], ids[1]]);
        assert_eq!(
            m.move_tab(TabId(999), 0),
            Err(TabsError::NotFound(TabId(999)))
        );
    }

    #[test]
    fn neighbor_wraps() {
        let now = Instant::now();
        let (m, ids) = manager_with(3, now);
        assert_eq!(m.neighbor(ids[0], 1), Some(ids[1]));
        assert_eq!(m.neighbor(ids[2], 1), Some(ids[0]));
        assert_eq!(m.neighbor(ids[0], -1), Some(ids[2]));
        assert_eq!(m.neighbor(TabId(999), 1), None);
    }

    #[test]
    fn lru_candidates_skip_active_recent_and_protected() {
        let t0 = Instant::now();
        let (mut m, ids) = manager_with(4, t0);
        // ids[0]: 가장 오래됨, ids[1]: 보호됨, ids[2]: 최근 사용, ids[3]: 활성
        m.get_mut(ids[1]).unwrap().protection_mut().media_playing = true;
        m.get_mut(ids[2])
            .unwrap()
            .touch(t0 + Duration::from_secs(590));
        m.get_mut(ids[0])
            .unwrap()
            .touch(t0 + Duration::from_secs(10));
        // 활성 탭은 오래되었어도(t0) 후보에서 제외되어야 한다.
        m.activate(ids[3], USER, t0).unwrap();

        let now = t0 + Duration::from_secs(600);
        let min_idle = Duration::from_secs(300);
        let got = m.lru_candidates(TabState::Suspended, TransitionCause::Policy, min_idle, now);
        assert_eq!(got, vec![ids[0]]);

        // 보호 사유 확인
        let err = m
            .get(ids[1])
            .unwrap()
            .plan_transition(TabState::Suspended, TransitionCause::Policy)
            .unwrap_err();
        assert_eq!(
            err,
            TransitionError::Protected {
                to: TabState::Suspended,
                reason: ProtectionReason::MediaPlaying
            }
        );
    }

    #[test]
    fn lru_candidates_sorted_oldest_first() {
        let t0 = Instant::now();
        let (mut m, ids) = manager_with(3, t0);
        m.get_mut(ids[0])
            .unwrap()
            .touch(t0 + Duration::from_secs(30));
        m.get_mut(ids[1])
            .unwrap()
            .touch(t0 + Duration::from_secs(10));
        m.get_mut(ids[2])
            .unwrap()
            .touch(t0 + Duration::from_secs(20));
        let now = t0 + Duration::from_secs(1000);
        let got = m.lru_candidates(
            TabState::Unloaded,
            TransitionCause::Policy,
            Duration::ZERO,
            now,
        );
        assert_eq!(got, vec![ids[1], ids[2], ids[0]]);
    }

    #[test]
    fn ai_close_blocked_by_ai_task_and_download() {
        let now = Instant::now();
        let setters: [fn(&mut crate::Protection); 2] =
            [|p| p.ai_task = true, |p| p.downloading = true];
        for set in setters {
            let (mut m, ids) = manager_with(1, now);
            set(m.get_mut(ids[0]).unwrap().protection_mut());
            assert!(matches!(
                m.close(ids[0], TransitionCause::Ai, now),
                Err(TabsError::Transition(TransitionError::Protected { .. }))
            ));
            assert_eq!(m.len(), 1);
            assert!(m.close(ids[0], USER, now).is_ok());
        }
    }

    #[test]
    fn policy_cannot_close_unloaded_tab() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(1, now);
        m.get_mut(ids[0])
            .unwrap()
            .transition(TabState::Unloaded, USER, now)
            .unwrap();
        assert!(matches!(
            m.close(ids[0], TransitionCause::Policy, now),
            Err(TabsError::Transition(TransitionError::NotAllowed { .. }))
        ));
    }

    #[test]
    fn set_background_state_cycles_and_guards_active() {
        const POLICY: TransitionCause = TransitionCause::Policy;
        let now = Instant::now();
        let (mut m, ids) = manager_with(2, now);
        m.activate(ids[0], USER, now).unwrap();

        assert_eq!(
            m.set_background_state(ids[1], TabState::Suspended, POLICY, now),
            Ok(EngineAction::Suspend)
        );
        assert_eq!(
            m.set_background_state(ids[1], TabState::Unloaded, POLICY, now),
            Ok(EngineAction::Release)
        );
        assert_eq!(
            m.set_background_state(ids[1], TabState::Idle, USER, now),
            Ok(EngineAction::Recreate)
        );
        // 활성 탭과 ACTIVE/CLOSED 대상은 거부
        assert!(m
            .set_background_state(ids[0], TabState::Idle, USER, now)
            .is_err());
        assert!(m
            .set_background_state(ids[1], TabState::Active, USER, now)
            .is_err());
        assert!(m
            .set_background_state(ids[1], TabState::Closed, USER, now)
            .is_err());
        assert_eq!(m.active_id(), Some(ids[0]));
        // 보호된 탭은 정책으로 절전할 수 없다
        m.get_mut(ids[1]).unwrap().protection_mut().media_playing = true;
        assert!(matches!(
            m.set_background_state(ids[1], TabState::Suspended, POLICY, now),
            Err(TabsError::Transition(TransitionError::Protected { .. }))
        ));
        // 언로드된 탭을 활성화하면 엔진을 다시 만든다
        m.get_mut(ids[1]).unwrap().protection_mut().media_playing = false;
        m.set_background_state(ids[1], TabState::Unloaded, POLICY, now)
            .unwrap();
        assert_eq!(
            m.activate(ids[1], USER, now).unwrap().action,
            EngineAction::RecreateAndShow
        );
    }

    #[test]
    fn revert_state_keeps_single_active_tab() {
        let now = Instant::now();
        let (mut m, ids) = manager_with(2, now);
        m.activate(ids[0], USER, now).unwrap();
        m.get_mut(ids[1])
            .unwrap()
            .transition(TabState::Suspended, USER, now)
            .unwrap();
        assert!(m.revert_state(ids[1], TabState::Active).is_err());
        assert!(m.revert_state(ids[0], TabState::Idle).is_err());
        assert_eq!(m.revert_state(ids[1], TabState::Idle), Ok(()));
        assert_eq!(m.get(ids[1]).unwrap().state(), TabState::Idle);
    }
}
