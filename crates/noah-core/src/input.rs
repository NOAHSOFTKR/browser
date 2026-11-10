//! 엔진/UI 공용 키 입력 표현.
//!
//! 가상 키 코드(VK)는 Windows 값을 그대로 쓰지만 타입은 플랫폼 독립적으로 둔다.
//! 이렇게 하면 단축키 매핑을 모든 플랫폼에서 단위 테스트할 수 있다.

/// 눌린 키와 수정 키 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyChord {
    /// Windows 가상 키 코드.
    pub vk: u32,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyChord {
    pub const fn plain(vk: u32) -> Self {
        Self {
            vk,
            ctrl: false,
            shift: false,
            alt: false,
        }
    }
    pub const fn ctrl(vk: u32) -> Self {
        Self {
            vk,
            ctrl: true,
            shift: false,
            alt: false,
        }
    }
    pub const fn ctrl_shift(vk: u32) -> Self {
        Self {
            vk,
            ctrl: true,
            shift: true,
            alt: false,
        }
    }
    pub const fn alt(vk: u32) -> Self {
        Self {
            vk,
            ctrl: false,
            shift: false,
            alt: true,
        }
    }
}

/// 이 프로젝트에서 사용하는 Windows 가상 키 코드.
pub mod vk {
    pub const TAB: u32 = 0x09;
    pub const RETURN: u32 = 0x0D;
    pub const ESCAPE: u32 = 0x1B;
    pub const PRIOR: u32 = 0x21; // Page Up
    pub const NEXT: u32 = 0x22; // Page Down
    pub const LEFT: u32 = 0x25;
    pub const RIGHT: u32 = 0x27;
    pub const KEY_0: u32 = 0x30;
    pub const KEY_1: u32 = 0x31;
    pub const KEY_8: u32 = 0x38;
    pub const KEY_9: u32 = 0x39;
    pub const D: u32 = 0x44;
    pub const L: u32 = 0x4C;
    pub const R: u32 = 0x52;
    pub const T: u32 = 0x54;
    pub const W: u32 = 0x57;
    pub const F4: u32 = 0x73;
    pub const F5: u32 = 0x74;
    pub const F6: u32 = 0x75;
}
