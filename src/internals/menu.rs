//! The main menu, `c_application_state_menu` (object size `0xccda0` on 1.15.28, `0xccbe0` on
//! 1.15.27).

/// Offsets (1.15.32, unchanged from 1.15.28).
pub mod off {
    // i32, the main menu's fade-in step counter, incremented once a frame (see
    // `aob::MENU_FADE_STEP`, where the menu state is in R13). 0xbdcf0 on 1.15.19 and 1.15.27.
    pub const MENU_FADE_CUR: usize = 0xbdeb0;
}
