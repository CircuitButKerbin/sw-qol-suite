//! This module contains logic for filtering windows messages.

use std::collections::HashSet;

use bitflags::bitflags;
use windows::Win32::UI::WindowsAndMessaging::*;

bitflags! {
    /// Bitflag for specifying types of window message to be filtered.
    ///
    /// Return this on [`ImguiRenderLoop::message_filter`](crate::ImguiRenderLoop::message_filter)
    /// to filter certain types of window message.
    ///
    /// You can use bitwise-or to combine multiple flags.
    ///
    /// Example usage:
    /// ```no_run
    /// // impl ImguiRenderLoop for ...
    /// fn message_filter(&self, _io: &Io) -> MessageFilter {
    ///     if self.visible {
    ///         MessageFilter::InputAll | MessageFilter::WindowClose
    ///     } else {
    ///         MessageFilter::empty()
    ///     }
    /// }
    /// ```
    #[repr(transparent)]
    pub struct MessageFilter: u32 {
        /// Blocks keyboard input event messages.
        const InputKeyboard = 1u32 << 0;
        /// Blocks mouse input event message.
        const InputMouse = 1u32 << 1;
        /// Blocks raw input event messages.
        const InputRaw = 1u32 << 2;

        /// Blocks window gain/lose focus event messages.
        const WindowFocus = 1u32 << 8;
        /// Blocks window control event messages
        /// like move, resize, minimize, etc.
        const WindowControl = 1u32 << 9;
        /// Blocks window close messages.
        const WindowClose = 1u32 << 10;

        /// Blocks messages ID from 0 to `WM_USER` - 1
        /// (the range for system-defined messages).
        const RangeSystemDefined = 1u32 << 28;
        /// Blocks messages ID from `WM_USER` to `WM_APP` - 1
        /// (the range for private window classes like form button).
        const RangePrivateReserved = 1u32 << 29;
        /// Blocks messages ID from `WM_APP` to 0xBFFF
        /// (the range for internal use of user application).
        const RangeAppPrivate = 1u32 << 30;
        /// Blocks messages ID from 0xC000 to 0xFFFF
        /// (the range for registered use between user applications).
        const RangeAppRegistered = 1u32 << 31;

        /// Blocks keyboard, mouse, raw input messages.
        const InputAll = Self::InputKeyboard.bits() | Self::InputMouse.bits() | Self::InputRaw.bits();
        /// Blocks window focus, control, close messages.
        const WindowAll = Self::WindowFocus.bits() | Self::WindowControl.bits() | Self::WindowClose.bits();
    }
}

impl MessageFilter {
    /// Check whether the message ID is blocked by this filter
    pub(crate) fn is_blocking(&self, message_id: u32) -> bool {
        if match message_id {
            0x0000..=0x03FF => self.contains(Self::RangeSystemDefined),
            WM_USER..=0x7FFF => self.contains(Self::RangePrivateReserved),
            WM_APP..=0xBFFF => self.contains(Self::RangeAppPrivate),
            0xC000..=0xFFFF => self.contains(Self::RangeAppRegistered),
            0x10000.. => return false,
        } {
            return true;
        }

        match message_id {
            WM_KEYFIRST..=WM_KEYLAST => self.contains(Self::InputKeyboard),
            WM_MOUSEFIRST..=WM_MOUSELAST => self.contains(Self::InputMouse),
            WM_INPUT => self.contains(Self::InputRaw),

            WM_MOUSEACTIVATE | WM_ACTIVATEAPP | WM_ACTIVATE | WM_SETFOCUS | WM_KILLFOCUS
            | WM_ENABLE => self.contains(Self::WindowFocus),

            WM_SYSCOMMAND | WM_GETMINMAXINFO | WM_ENTERSIZEMOVE | WM_EXITSIZEMOVE
            | WM_WINDOWPOSCHANGING | WM_WINDOWPOSCHANGED | WM_SHOWWINDOW | WM_MOVING | WM_MOVE
            | WM_SIZING | WM_SIZE => self.contains(Self::WindowControl),

            WM_CLOSE => self.contains(Self::WindowClose),
            _ => false,
        }
    }
}

/// The keys and mouse buttons the program saw go down and not come up again.
///
/// A filter that starts blocking while one of them is held must not block its release, or the
/// program goes on as if it was held until it is pressed and released again.
#[derive(Debug, Default)]
pub(crate) struct HeldInputs(HashSet<HeldInput>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HeldInput {
    /// Virtual key, and scan code with the extended bit (it tells left from right).
    Key(usize, usize),
    Left,
    Right,
    Middle,
    /// `XBUTTON1` or `XBUTTON2`.
    Extra(usize),
}

impl HeldInputs {
    /// Whether the program gets this message, which its filter blocks or not (`blocked`).
    /// Has to see every message, in order.
    pub(crate) fn passes(
        &mut self,
        message_id: u32,
        wparam: usize,
        lparam: isize,
        blocked: bool,
    ) -> bool {
        let key = HeldInput::Key(wparam, (lparam as usize >> 16) & 0x1ff);
        let extra = HeldInput::Extra((wparam >> 16) & 0xffff);

        let (input, down) = match message_id {
            WM_KEYDOWN | WM_SYSKEYDOWN => (key, true),
            WM_KEYUP | WM_SYSKEYUP => (key, false),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (HeldInput::Left, true),
            WM_LBUTTONUP => (HeldInput::Left, false),
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => (HeldInput::Right, true),
            WM_RBUTTONUP => (HeldInput::Right, false),
            WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => (HeldInput::Middle, true),
            WM_MBUTTONUP => (HeldInput::Middle, false),
            WM_XBUTTONDOWN | WM_XBUTTONDBLCLK => (extra, true),
            WM_XBUTTONUP => (extra, false),
            WM_KILLFOCUS => {
                // releases go to another window from here on
                self.0.clear();
                return !blocked;
            },
            _ => return !blocked,
        };

        if down {
            if !blocked {
                self.0.insert(input);
            }
            !blocked
        } else {
            // `|` and not `||`: it is no longer held either way
            self.0.remove(&input) | !blocked
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 0x57;
    const W_DOWN: isize = 0x0011_0001;
    const W_UP: isize = 0xc011_0001;

    #[test]
    fn release_of_a_held_key_passes() {
        let mut held = HeldInputs::default();
        assert!(held.passes(WM_KEYDOWN, W, W_DOWN, false));
        // the cursor moves over a window: repeats are blocked, the release isn't
        assert!(!held.passes(WM_KEYDOWN, W, W_DOWN, true));
        assert!(held.passes(WM_KEYUP, W, W_UP, true));
        // once
        assert!(!held.passes(WM_KEYUP, W, W_UP, true));
    }

    #[test]
    fn input_for_the_overlay_stays_blocked() {
        let mut held = HeldInputs::default();
        assert!(!held.passes(WM_KEYDOWN, W, W_DOWN, true));
        assert!(!held.passes(WM_KEYUP, W, W_UP, true));
        assert!(!held.passes(WM_LBUTTONDOWN, 1, 0, true));
        assert!(!held.passes(WM_LBUTTONUP, 0, 0, true));
        assert!(!held.passes(WM_MOUSEMOVE, 0, 0, true));
    }

    #[test]
    fn mouse_buttons_are_told_apart() {
        let mut held = HeldInputs::default();
        assert!(held.passes(WM_RBUTTONDOWN, 2, 0, false));
        assert!(held.passes(WM_XBUTTONDOWN, 0x0001_0020, 0, false));
        assert!(!held.passes(WM_LBUTTONUP, 0, 0, true));
        assert!(!held.passes(WM_XBUTTONUP, 0x0002_0000, 0, true));
        assert!(held.passes(WM_XBUTTONUP, 0x0001_0000, 0, true));
        assert!(held.passes(WM_RBUTTONUP, 0, 0, true));
    }

    #[test]
    fn left_and_right_control_are_told_apart() {
        let mut held = HeldInputs::default();
        assert!(held.passes(WM_KEYDOWN, 0x11, 0x001d_0001, false));
        assert!(!held.passes(WM_KEYUP, 0x11, 0xc11d_0001, true));
        assert!(held.passes(WM_KEYUP, 0x11, 0xc01d_0001, true));
    }

    /// Alt changes which message a key's release is, but not which key it is.
    #[test]
    fn release_as_a_system_key_passes() {
        let mut held = HeldInputs::default();
        assert!(held.passes(WM_KEYDOWN, W, W_DOWN, false));
        assert!(held.passes(WM_SYSKEYUP, W, W_UP, true));
    }

    #[test]
    fn nothing_is_held_after_losing_the_focus() {
        let mut held = HeldInputs::default();
        assert!(held.passes(WM_LBUTTONDOWN, 1, 0, false));
        assert!(held.passes(WM_KILLFOCUS, 0, 0, false));
        assert!(!held.passes(WM_LBUTTONUP, 0, 0, true));
    }
}
