use crate::internals::aob;

use super::{Defaults, InjectAt, Tweak, TweakConfig, EditSection};

const SUPPORT_CHECK_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const MERGE_CHECK_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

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

        // --- support check

        #[rustfmt::skip]
        let disable_support_check_inject = builder.injection(
            // The start of the function that determines if a component placement has support
            &aob::PLACEMENT_SUPPORT_CHECK,
            // basically just early exit `return true`
            vec![
                0xB0, 0x01, // MOV  al,01
                0xC3,       // RET
            ],
            InjectAt::Start,
        )?;

        builder
            .toggle("Disable Placement Support Check", SUPPORT_CHECK_DEFAULTS)
            .section(EditSection::Placement)
            .tooltip("Normally many parts (eg. pipes) need support on a side in order to place them.\nThis disables that check.")
            .config_key("disable_placement_support_check")
            .injection(disable_support_check_inject, false)
            .build()?;

        // --- merge check

        #[rustfmt::skip]
        let disable_merge_check_inject = builder.injection(
            // The start of the function that determines if a merge is valid
            &aob::MERGE_CHECK,
            // basically just early exit `return true`
            vec![
                0xB0, 0x01, // MOV  al,01
                0xC3, // RET
            ],
            InjectAt::Start,
        )?;

        builder
            .toggle("Disable Merge Check", MERGE_CHECK_DEFAULTS)
            .section(EditSection::Placement)
            .tooltip("Normally two subgrids must be touching in order to merge them.\nThis disables that check.")
            .config_key("disable_merge_check")
            .injection(disable_merge_check_inject, false)
            .build()?;

        Ok(Self)
    }
}
