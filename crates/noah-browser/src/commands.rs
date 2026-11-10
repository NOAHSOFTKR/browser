//! 브라우저 명령과 단축키 매핑 (플랫폼 독립).
//!
//! 같은 매핑을 네이티브 컨트롤 포커스(메시지 루프)와 WebView 포커스
//! (`AcceleratorKeyPressed`) 양쪽에서 사용하여 동작을 일치시킨다.

use noah_core::input::{vk, KeyChord};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    MoveTabLeft,
    MoveTabRight,
    /// 0 부터 시작하는 탭 위치.
    SelectTab(usize),
    SelectLastTab,
    FocusAddress,
    Back,
    Forward,
    Reload,
    /// 로딩 중이면 중지, 아니면 새로고침 (툴바 버튼).
    ReloadOrStop,
    /// 주소창 입력으로 이동 (주소창에서 Enter).
    NavigateAddress,
    /// 주소창 편집 취소 (주소창에서 Esc).
    CancelAddressEdit,
}

/// 단축키 → 명령. 수정 키 조합이 정확히 일치해야 한다.
pub fn command_for_chord(c: KeyChord) -> Option<Command> {
    use Command::*;
    let KeyChord {
        vk: key,
        ctrl,
        shift,
        alt,
    } = c;
    let cmd = match (ctrl, shift, alt, key) {
        (true, false, false, vk::T) => NewTab,
        (true, false, false, vk::W | vk::F4) => CloseTab,
        (true, false, false, vk::TAB | vk::NEXT) => NextTab,
        (true, true, false, vk::TAB) => PrevTab,
        (true, false, false, vk::PRIOR) => PrevTab,
        (true, true, false, vk::PRIOR) => MoveTabLeft,
        (true, true, false, vk::NEXT) => MoveTabRight,
        (true, false, false, k @ vk::KEY_1..=vk::KEY_8) => SelectTab((k - vk::KEY_1) as usize),
        (true, false, false, vk::KEY_9) => SelectLastTab,
        (true, false, false, vk::L) => FocusAddress,
        (false, false, true, vk::D) => FocusAddress,
        (false, false, false, vk::F6) => FocusAddress,
        (false, false, true, vk::LEFT) => Back,
        (false, false, true, vk::RIGHT) => Forward,
        (false, false, false, vk::F5) => Reload,
        (true, false, false, vk::R) => Reload,
        _ => return None,
    };
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_shortcuts() {
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::T)),
            Some(Command::NewTab)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::W)),
            Some(Command::CloseTab)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::F4)),
            Some(Command::CloseTab)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::TAB)),
            Some(Command::NextTab)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl_shift(vk::TAB)),
            Some(Command::PrevTab)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::NEXT)),
            Some(Command::NextTab)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::PRIOR)),
            Some(Command::PrevTab)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl_shift(vk::PRIOR)),
            Some(Command::MoveTabLeft)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl_shift(vk::NEXT)),
            Some(Command::MoveTabRight)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::KEY_1)),
            Some(Command::SelectTab(0))
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::KEY_8)),
            Some(Command::SelectTab(7))
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::KEY_9)),
            Some(Command::SelectLastTab)
        );
    }

    #[test]
    fn navigation_shortcuts() {
        assert_eq!(
            command_for_chord(KeyChord::alt(vk::LEFT)),
            Some(Command::Back)
        );
        assert_eq!(
            command_for_chord(KeyChord::alt(vk::RIGHT)),
            Some(Command::Forward)
        );
        assert_eq!(
            command_for_chord(KeyChord::plain(vk::F5)),
            Some(Command::Reload)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::R)),
            Some(Command::Reload)
        );
        assert_eq!(
            command_for_chord(KeyChord::ctrl(vk::L)),
            Some(Command::FocusAddress)
        );
        assert_eq!(
            command_for_chord(KeyChord::alt(vk::D)),
            Some(Command::FocusAddress)
        );
        assert_eq!(
            command_for_chord(KeyChord::plain(vk::F6)),
            Some(Command::FocusAddress)
        );
    }

    #[test]
    fn unrelated_keys_pass_through_to_page() {
        // 웹페이지와 편집 컨트롤이 써야 하는 키는 가로채지 않는다.
        for chord in [
            KeyChord::plain(vk::LEFT),
            KeyChord::plain(vk::ESCAPE),
            KeyChord::plain(vk::RETURN),
            KeyChord::plain(vk::TAB),
            KeyChord::ctrl(0x41), // Ctrl+A
            KeyChord::ctrl(0x43), // Ctrl+C
            KeyChord::ctrl(0x56), // Ctrl+V
            KeyChord::ctrl(vk::LEFT),
            KeyChord::ctrl(vk::KEY_0),
            KeyChord::plain(vk::T),
            KeyChord::ctrl_shift(vk::T), // 닫은 탭 복원은 Phase 4
            KeyChord {
                vk: vk::W,
                ctrl: true,
                shift: false,
                alt: true,
            },
        ] {
            assert_eq!(command_for_chord(chord), None, "{chord:?}");
        }
    }
}
