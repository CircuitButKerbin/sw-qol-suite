use std::arch::naked_asm;

use crate::internals::aob;

use super::{Defaults, InjectAt, Tweak, TweakConfig};

const FAST_MENU_FADE_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const SKIP_LOAD_FINISH_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

pub struct FastLoadingAnimationsTweak;

impl TweakConfig for FastLoadingAnimationsTweak {
    const CONFIG_ID: &'static str = "fast_loading_animations_tweak";
}

impl Tweak for FastLoadingAnimationsTweak {
    #[allow(clippy::too_many_lines)]
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Performance"));

        // --- main menu fading

        // ```
        // ... // some junk because I need more space to inject
        // menu_state.fade_cur++;
        // ```

        let menu_fade_injection = builder
            .injection(
                &aob::MENU_FADE_STEP,
                {
                    // CALL custom_fade
                    let mut inject = vec![0xff, 0x15, 0x02, 0x00, 0x00, 0x00, 0xeb, 0x08];
                    inject.extend_from_slice(&(custom_fade as *const () as usize).to_le_bytes());
                    // pad with NOP
                    inject.resize(aob::MENU_FADE_STEP.size(), 0x90);
                    inject
                },
                InjectAt::Start,
            )?;

        builder
            .toggle("Fast Main Menu Fade", FAST_MENU_FADE_DEFAULTS)
            .tooltip("Speeds up the main menu loading fade")
            .config_key("fast_main_menu_fade")
            .injection(menu_fade_injection, false)
            .build()?;

        // --- skip loading wheel finish animation

        #[rustfmt::skip]
        let skip_load_finish_injection = builder.injection(
            // `&& (visual_progress == 1.0)`
            &aob::LOADING_FINISH_CHECK,
            // NOP the JNZ
            vec![0x90, 0x90],
            InjectAt::End,
        )?;

        builder
            .toggle("Skip Loading Finish Animation", SKIP_LOAD_FINISH_DEFAULTS)
            .tooltip("Skips the animation of the progress bar going to 100%")
            .config_key("skip_loading_finish_animation")
            .injection(skip_load_finish_injection, false)
            .build()?;

        Ok(Self)
    }
}

/// Called from the patched menu fade step (see `menu_fade_injection`): redoes the two
/// instructions the patch replaced, then advances the fade by 15 instead of 1.
///
/// Naked, because it works on the caller's registers (RAX, R13, R15) and has to make a call of
/// its own: on entry the stack is off by our return address, so it reserves the callee's
/// 32 byte shadow space plus 8 bytes to realign it. Without that, the callee's shadow space
/// would be our return address and the game's frame.
#[unsafe(naked)]
extern "system" fn custom_fade() {
    naked_asm!(
        "sub rsp, 0x28",
        "mov rdx, r15",                      // original code
        "call [rax + 0xf0]",                 // original code
        "add dword ptr [r13 + {fade_cur}], 15", // inc by 15 instead of 1
        "add rsp, 0x28",
        "ret",
        fade_cur = const crate::internals::menu::off::MENU_FADE_CUR,
    );
}
