use hudhook::windows::Win32::UI::WindowsAndMessaging::{HWND_NOTOPMOST, WS_POPUP};
use crate::internals::aob;

use super::{Defaults, InjectAt, Tweak, TweakConfig};

const NO_MINIMIZE_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const BORDERLESS_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

pub struct FullscreenTweak;

impl TweakConfig for FullscreenTweak {
    const CONFIG_ID: &'static str = "fullscreen_tweak";
}

impl Tweak for FullscreenTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        // remove auto minimize

        #[rustfmt::skip]
        let no_minimize_injection = builder.injection(
            // code that minimizes the window on lost focus
            &aob::MINIMIZE_ON_FOCUS_LOSS,
            // NOP the ShowWindow call
            vec![0x90; 6],
            InjectAt::End,
        )?;

        // remove forced top level

        #[rustfmt::skip]
        let no_topmost_injection = builder.injection(
            // hWndInsertAfter arg for SetWindowPos
            &aob::WINDOW_TOPMOST_ARG,
            // change HWND_TOPMOST to HWND_NOTOPMOST
            HWND_NOTOPMOST.0.to_le_bytes()[0..4].to_vec(),
            InjectAt::End,
        )?;

        // force borderless

        #[rustfmt::skip]
        let borderless_injection = builder.injection(
            // the MOV is flags for SetWindowLongW
            &aob::FULLSCREEN_WINDOW_STYLE,
            // remove WS_POPUP flag
            (0x86000000 & !WS_POPUP.0).to_le_bytes().to_vec(),
            InjectAt::End,
        )?;

        builder
            .toggle("Disable Minimize on Lost Focus", NO_MINIMIZE_DEFAULTS)
            .tooltip("Prevents the window from automatically minimizing when you tab out in fullscreen.\nTurn fullscreen off and back on while enabled to fix window stuck on top")
            .config_key("disable_minimize_on_lost_focus")
            .injection(no_minimize_injection, false)
            .injection(no_topmost_injection, false)
            .build()?;

        builder
            .toggle("Force Borderless Fullscreen", BORDERLESS_DEFAULTS)
            .tooltip("Forces the window to open in borderless fullscreen instead of exclusive.\nYou need to toggle fullscreen for it to update.")
            .config_key("force_borderless_fullscreen")
            .injection(borderless_injection, false)
            .build()?;

        Ok(Self)
    }
}
