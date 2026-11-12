//! MCP 도구 호출 처리 (UI 스레드).
//!
//! AI 의 요청은 `TransitionCause::Ai` 로 상태 머신을 거치므로, 보호된 탭(입력 중인 폼, 다운로드,
//! 미디어 재생)은 AI 가 닫거나 절전할 수 없다. 모든 호출은 로그에 남긴다 (감사 기록).
//! 페이지 로드나 스크립트 결과를 기다려야 하는 호출은 대기 목록에 넣고, 해당 이벤트가 오면 응답한다.

use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use noah_core::address;
use noah_core::tabs::InsertPosition;
use noah_core::{TabId, TabState, TransitionCause};
use noah_mcp::{Reply, Request, TabInfo};
use noah_webview2::{describe_web_error, EngineError};

use super::super::mcp_bridge::{McpCall, McpResult};
use super::super::{post_event, AppEvent};
use super::{App, EngineSlot, EnvState, FORM_CHECK_JS};

/// 페이지 로드나 스크립트 결과를 기다리는 최대 시간.
const UI_TIMEOUT: Duration = Duration::from_secs(40);

const GET_TEXT_JS: &str =
    "(function () { return document.body ? document.body.innerText : ''; })()";

const AI: TransitionCause = TransitionCause::Ai;

pub(super) struct McpState {
    calls: Receiver<McpCall>,
    allow_evaluate: bool,
    pending: Vec<Pending>,
    next_seq: u64,
}

impl McpState {
    pub(super) fn new(calls: Receiver<McpCall>, allow_evaluate: bool) -> Self {
        Self {
            calls,
            allow_evaluate,
            pending: Vec::new(),
            next_seq: 0,
        }
    }
}

struct Pending {
    tab: TabId,
    wait: Wait,
    reply: Sender<McpResult>,
    deadline: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// 페이지 로드 완료를 기다림.
    Navigation,
    /// 스크립트 결과를 그대로 돌려줌.
    Script(u64),
    /// 닫기 전 폼 입력 검사 결과를 기다림.
    CloseCheck(u64),
}

enum Outcome {
    Reply(Reply),
    Wait(TabId, Wait),
}

impl App {
    /// 대기 중인 MCP 호출을 모두 처리하고, 시간이 지난 대기를 정리한다.
    pub(super) fn drain_mcp(&mut self) {
        while let Some(call) = self.mcp.as_ref().and_then(|m| m.calls.try_recv().ok()) {
            self.handle_mcp_call(call);
        }
        let now = Instant::now();
        self.mcp_complete(
            |p| p.deadline <= now,
            Err("Timed out waiting for the page".to_owned()),
        );
    }

    fn handle_mcp_call(&mut self, call: McpCall) {
        let line = call.request.audit_line();
        match self.mcp_dispatch(call.request) {
            Ok(Outcome::Reply(reply)) => {
                tracing::info!("MCP {line} → 완료");
                let _ = call.reply.send(Ok(reply));
            }
            Ok(Outcome::Wait(tab, wait)) => {
                tracing::info!("MCP {line} → 대기 ({wait:?})");
                if let Some(mcp) = self.mcp.as_mut() {
                    mcp.pending.push(Pending {
                        tab,
                        wait,
                        reply: call.reply,
                        deadline: Instant::now() + UI_TIMEOUT,
                    });
                }
                self.mcp_refresh_protection();
            }
            Err(e) => {
                tracing::info!("MCP {line} → 거부: {e}");
                let _ = call.reply.send(Err(e));
            }
        }
    }

    fn mcp_dispatch(&mut self, request: Request) -> Result<Outcome, String> {
        match request {
            Request::ListTabs => Ok(Outcome::Reply(Reply::Tabs(
                self.tabs
                    .ids()
                    .into_iter()
                    .filter_map(|id| self.mcp_tab_info(id))
                    .collect(),
            ))),
            Request::NewTab { url, background } => {
                let url = url.map(|u| self.mcp_url(&u)).transpose()?;
                if matches!(self.env, EnvState::Failed) {
                    return Err("The browser engine is not available".to_owned());
                }
                let wait = url.is_some();
                let id = self.open_tab(
                    url.unwrap_or_else(|| "about:blank".to_owned()),
                    InsertPosition::End,
                    !background,
                );
                if wait {
                    Ok(Outcome::Wait(id, Wait::Navigation))
                } else {
                    self.mcp_tab_reply(id)
                }
            }
            Request::CloseTab { tab } => {
                let id = self.mcp_tab(Some(tab))?;
                if self.tabs.len() <= 1 {
                    return Err("Cannot close the last tab (it would close the window)".to_owned());
                }
                let state = self.mcp_state(id)?;
                self.tabs
                    .get(id)
                    .ok_or("The tab was closed")?
                    .plan_transition(TabState::Closed, AI)
                    .map_err(|e| e.to_string())?;
                // 화면에 있거나 실행 중인 페이지는 입력 중인 폼이 있는지 먼저 확인한다.
                // 절전된 탭은 절전 직전의 검사 결과가 보호 플래그에 남아 있다.
                let running = matches!(state, TabState::Active | TabState::Idle);
                if running && self.webview(id).is_some() {
                    return self.mcp_script(id, FORM_CHECK_JS, Wait::CloseCheck);
                }
                self.close_tab_as(id, AI)?;
                Ok(Outcome::Reply(Reply::Message(format!("Closed {id}"))))
            }
            Request::ActivateTab { tab } => {
                let id = self.mcp_tab(Some(tab))?;
                self.activate(id);
                if self.tabs.active_id() != Some(id) {
                    return Err("The tab could not be activated".to_owned());
                }
                self.mcp_tab_reply(id)
            }
            Request::Navigate { tab, url } => {
                let id = self.mcp_tab(tab)?;
                let url = self.mcp_url(&url)?;
                let state = self.mcp_state(id)?;
                if let Some(t) = self.tabs.get_mut(id) {
                    t.set_url(url.clone());
                }
                if state == TabState::Unloaded {
                    // 엔진을 다시 만들면 준비 완료 시 방금 저장한 URL 로 이동한다.
                    self.mcp_set_idle(id)?;
                } else {
                    self.mcp_wake(id)?;
                    match self.engines.get(&id).map(|e| &e.slot) {
                        Some(EngineSlot::Ready(w)) => {
                            w.navigate(&url).map_err(|e| e.to_string())?;
                        }
                        // 준비 완료 시 저장한 URL 로 이동한다.
                        Some(EngineSlot::WaitingEnvironment | EngineSlot::Creating) => {}
                        _ => return Err("The tab's engine failed to start".to_owned()),
                    }
                }
                if self.tabs.active_id() == Some(id) && !self.address_has_focus() {
                    self.update_address_bar();
                }
                Ok(Outcome::Wait(id, Wait::Navigation))
            }
            Request::GetText { tab } => {
                let id = self.mcp_tab(tab)?;
                self.mcp_script(id, GET_TEXT_JS, Wait::Script)
            }
            Request::Evaluate { tab, script } => {
                if !self.mcp.as_ref().is_some_and(|m| m.allow_evaluate) {
                    return Err("browser_evaluate is disabled".to_owned());
                }
                let id = self.mcp_tab(tab)?;
                self.mcp_script(id, &script, Wait::Script)
            }
            Request::SuspendTab { tab } => {
                let id = self.mcp_tab(Some(tab))?;
                match self.mcp_state(id)? {
                    TabState::Active => Err("Cannot suspend the active tab".to_owned()),
                    TabState::Suspended => self.mcp_tab_reply(id),
                    TabState::Idle => {
                        self.tabs
                            .get(id)
                            .ok_or("The tab was closed")?
                            .plan_transition(TabState::Suspended, AI)
                            .map_err(|e| e.to_string())?;
                        if self.is_busy(id) || self.webview(id).is_none() {
                            return Err("The tab is still loading".to_owned());
                        }
                        // 절전 전에 폼 입력 여부를 기록해 두어, 이후 자동 언로드가 입력을 버리지 않게 한다.
                        self.start_form_check(id, TabState::Suspended);
                        Ok(Outcome::Reply(Reply::Message(format!(
                            "Suspend requested for {id}. Check browser_list_tabs for the result."
                        ))))
                    }
                    state => Err(format!("The tab is {state} and cannot be suspended")),
                }
            }
            Request::ResumeTab { tab } => {
                let id = self.mcp_tab(Some(tab))?;
                match self.mcp_state(id)? {
                    TabState::Unloaded => {
                        self.mcp_set_idle(id)?;
                        Ok(Outcome::Wait(id, Wait::Navigation))
                    }
                    _ => {
                        self.mcp_wake(id)?;
                        self.mcp_tab_reply(id)
                    }
                }
            }
        }
    }

    // ── 대기 완료 ──────────────────────────────────────────────────────

    pub(super) fn mcp_on_navigation(&mut self, id: TabId, success: bool, status: i32) {
        if self.mcp.is_none() {
            return;
        }
        let result = if success {
            self.mcp_tab_info(id)
                .map(Reply::Tab)
                .ok_or_else(|| "The tab was closed".to_owned())
        } else {
            match describe_web_error(status) {
                // 다른 이동으로 취소된 경우: 새 이동의 완료를 계속 기다린다.
                None => return,
                Some(text) => Err(format!("Navigation failed: {text} (status {status})")),
            }
        };
        self.mcp_complete(|p| p.tab == id && p.wait == Wait::Navigation, result);
    }

    pub(super) fn mcp_on_script(&mut self, seq: u64, result: Result<String, EngineError>) {
        let Some(mcp) = self.mcp.as_mut() else { return };
        let Some(index) = mcp
            .pending
            .iter()
            .position(|p| matches!(p.wait, Wait::Script(s) | Wait::CloseCheck(s) if s == seq))
        else {
            return; // 이미 시간 초과로 정리됨
        };
        let pending = mcp.pending.remove(index);
        // 닫기 전에 이 호출이 걸어 둔 AI 작업 보호를 푼다.
        self.mcp_refresh_protection();
        let reply = match pending.wait {
            Wait::CloseCheck(_) => {
                let dirty = result.is_ok_and(|json| json.trim() == "true");
                if dirty {
                    Err("The tab has unsaved form input and was not closed".to_owned())
                } else {
                    self.close_tab_as(pending.tab, AI)
                        .map(|()| Reply::Message(format!("Closed {}", pending.tab)))
                }
            }
            _ => result
                .map(Reply::ScriptValue)
                .map_err(|e| format!("Script failed: {e}")),
        };
        tracing::info!(
            "MCP 대기 {:?} {} → {}",
            pending.wait,
            pending.tab,
            if reply.is_ok() { "완료" } else { "실패" }
        );
        let _ = pending.reply.send(reply);
    }

    /// 탭이 닫혔을 때 그 탭을 기다리던 호출에 오류를 돌려준다.
    pub(super) fn mcp_on_tab_closed(&mut self, id: TabId) {
        self.mcp_complete(|p| p.tab == id, Err("The tab was closed".to_owned()));
    }

    fn mcp_complete(&mut self, matches: impl Fn(&Pending) -> bool, result: McpResult) {
        let Some(mcp) = self.mcp.as_mut() else { return };
        if !mcp.pending.iter().any(&matches) {
            return;
        }
        let (done, rest): (Vec<_>, Vec<_>) = mcp.pending.drain(..).partition(|p| matches(p));
        mcp.pending = rest;
        for pending in done {
            tracing::info!(
                "MCP 대기 {:?} {} → {}",
                pending.wait,
                pending.tab,
                if result.is_ok() { "완료" } else { "실패" }
            );
            let _ = pending.reply.send(result.clone());
        }
        self.mcp_refresh_protection();
    }

    /// 응답을 기다리는 호출이 있는 탭을 "AI 작업 중"으로 표시해 자동 절전/언로드에서 보호한다.
    fn mcp_refresh_protection(&mut self) {
        let Some(mcp) = self.mcp.as_ref() else { return };
        for id in self.tabs.ids() {
            let busy = mcp.pending.iter().any(|p| p.tab == id);
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.protection_mut().ai_task = busy;
            }
        }
    }

    // ── 도우미 ─────────────────────────────────────────────────────────

    fn mcp_tab(&self, tab: Option<u64>) -> Result<TabId, String> {
        match tab {
            Some(n) => {
                let id = TabId(n);
                self.tabs
                    .get(id)
                    .map(|_| id)
                    .ok_or_else(|| format!("No tab with id {n}"))
            }
            None => self
                .tabs
                .active_id()
                .ok_or_else(|| "There is no active tab".to_owned()),
        }
    }

    fn mcp_state(&self, id: TabId) -> Result<TabState, String> {
        self.tabs
            .get(id)
            .map(|t| t.state())
            .ok_or_else(|| "The tab was closed".to_owned())
    }

    fn mcp_tab_info(&self, id: TabId) -> Option<TabInfo> {
        let tab = self.tabs.get(id)?;
        Some(TabInfo {
            id: id.0,
            url: tab.url().to_owned(),
            title: tab.title().to_owned(),
            state: tab.state().as_str().to_owned(),
            active: self.tabs.active_id() == Some(id),
            loading: self.engines.get(&id).is_some_and(|e| e.loading),
        })
    }

    fn mcp_tab_reply(&self, id: TabId) -> Result<Outcome, String> {
        self.mcp_tab_info(id)
            .map(|info| Outcome::Reply(Reply::Tab(info)))
            .ok_or_else(|| "The tab was closed".to_owned())
    }

    /// 주소창과 같은 규칙으로 URL 을 검증한다 (`javascript:`, `file:` 등 차단).
    fn mcp_url(&self, input: &str) -> Result<String, String> {
        address::resolve(input, &self.search_template).map_err(|e| e.to_string())
    }

    /// 백그라운드 탭을 IDLE 로 올린다 (절전 해제 또는 언로드된 탭의 엔진 재생성).
    fn mcp_set_idle(&mut self, id: TabId) -> Result<(), String> {
        let action = self
            .tabs
            .set_background_state(id, TabState::Idle, AI, Instant::now())
            .map_err(|e| e.to_string())?;
        self.apply_engine_action(id, action);
        Ok(())
    }

    /// 절전된 탭이면 깨운다. 그 밖의 상태는 그대로 둔다.
    fn mcp_wake(&mut self, id: TabId) -> Result<(), String> {
        if self.mcp_state(id)? == TabState::Suspended {
            self.mcp_set_idle(id)?;
        }
        Ok(())
    }

    fn mcp_script(
        &mut self,
        id: TabId,
        script: &str,
        wait: fn(u64) -> Wait,
    ) -> Result<Outcome, String> {
        self.mcp_wake(id)?;
        let seq = match self.mcp.as_mut() {
            Some(mcp) => {
                mcp.next_seq += 1;
                mcp.next_seq
            }
            None => return Err("MCP is not enabled".to_owned()),
        };
        let webview = self.webview(id).ok_or_else(|| {
            "The tab has no loaded page (unloaded or still starting). \
             Use browser_resume_tab first."
                .to_owned()
        })?;
        webview
            .execute_script(script, move |result| {
                post_event(AppEvent::McpScript(seq, result));
            })
            .map_err(|e| e.to_string())?;
        Ok(Outcome::Wait(id, wait(seq)))
    }
}
