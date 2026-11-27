//! NOAHSOFT Browser Core.
//!
//! 이 크레이트는 웹 엔진(WebView2 등)과 GUI에 의존하지 않는 순수 로직만 담는다.
//! 따라서 모든 플랫폼에서 빌드/테스트할 수 있으며, 엔진 어댑터와 UI는
//! 여기서 정의한 상태와 결정(어떤 엔진 동작이 필요한지)을 따라 동작한다.
//!
//! - [`tab`]: 탭 생명주기 상태 머신 (ACTIVE / IDLE / SUSPENDED / UNLOADED / CLOSED)
//! - [`tabs`]: 탭 목록, 활성 탭, 순서, LRU 후보 선정
//! - [`address`]: 주소창 입력 → URL 또는 검색 URL 변환 (위험 스킴 차단)
//! - [`memory`]: 프로세스별 메모리 샘플 집계
//! - [`profile`]: 프로필 이름 검증과 데이터 경로 계산
//! - [`session`]: 열린 탭 목록 저장/복원 (세션 복구)
//! - [`input`]: 엔진/UI 공용 키 입력 표현

pub mod address;
pub mod input;
pub mod memory;
pub mod profile;
pub mod session;
pub mod tab;
pub mod tabs;

pub use tab::{EngineAction, Protection, Tab, TabId, TabState, TransitionCause, TransitionError};
pub use tabs::TabManager;
