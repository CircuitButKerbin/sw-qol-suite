//! Disable Placement Support Check and Disable Merge Check: each makes one of the editor's
//! checks always pass.
//!
//! Both are hooks that call through and then answer "yes", not a `mov al,1; ret` written over
//! the function's start (as they were up to 0.5.0). Under swml another mod can hook the same
//! function: Editor QOLs' Smart Piping hooks the support check. A byte patch can't share a
//! function with a hook: swml's jump went over the patch, and taking the patch out wrote the
//! old bytes into the jump. As hooks, both go into swml's chain (or a detour of our own when
//! injected), and whatever else is hooked there still runs.

use crate::internals::aob;
use crate::mem::FnSlot;

use super::{Defaults, EditSection, Tweak, TweakConfig};

const SUPPORT_CHECK_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const MERGE_CHECK_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

/// `(editor, definition, _, position, mirrored) -> bool` (in the low byte): whether a component
/// placed there has support.
type SupportCheckFn = extern "system" fn(usize, usize, usize, usize, u8) -> u64;
/// `(_, _, _) -> bool` (in the low byte): whether a merge is valid.
type MergeCheckFn = extern "system" fn(usize, usize, usize) -> u64;

static SUPPORT_CHECK_FN: FnSlot<SupportCheckFn> = FnSlot::new();
static MERGE_CHECK_FN: FnSlot<MergeCheckFn> = FnSlot::new();

/// The original's answer, made a yes.
fn yes(answer: u64) -> u64 {
    (answer & !0xff) | 1
}

extern "system" fn support_check_hook(editor: usize, definition: usize, extra: usize, position: usize, mirrored: u8) -> u64 {
    yes(SUPPORT_CHECK_FN.get()(editor, definition, extra, position, mirrored))
}

extern "system" fn merge_check_hook(a: usize, b: usize, c: usize) -> u64 {
    yes(MERGE_CHECK_FN.get()(a, b, c))
}

pub struct EditorPlacementTweak;

impl TweakConfig for EditorPlacementTweak {
    const CONFIG_ID: &'static str = "editor_placement_tweak";
}

impl Tweak for EditorPlacementTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));

        // SAFETY: the pattern matches the entry of the support check, which takes five
        // arguments (the last a byte) and returns a bool in AL (1.15.32, `FUN_140852c60`).
        let support_check_detour =
            unsafe { SUPPORT_CHECK_FN.detour(aob::PLACEMENT_SUPPORT_CHECK.find(builder.region)?, support_check_hook)? };
        // SAFETY: the pattern matches the entry of the merge check, which takes three arguments
        // and returns a bool in AL (1.15.32, `FUN_140522cb0`).
        let merge_check_detour =
            unsafe { MERGE_CHECK_FN.detour(aob::MERGE_CHECK.find(builder.region)?, merge_check_hook)? };

        builder
            .toggle("Disable Placement Support Check", SUPPORT_CHECK_DEFAULTS)
            .section(EditSection::Placement)
            .tooltip("Normally many parts (eg. pipes) need support on a side in order to place them.\nThis disables that check.")
            .config_key("disable_placement_support_check")
            .detour(support_check_detour, false)
            .build()?;

        builder
            .toggle("Disable Merge Check", MERGE_CHECK_DEFAULTS)
            .section(EditSection::Placement)
            .tooltip("Normally two subgrids must be touching in order to merge them.\nThis disables that check.")
            .config_key("disable_merge_check")
            .detour(merge_check_detour, false)
            .build()?;

        Ok(Self)
    }
}
