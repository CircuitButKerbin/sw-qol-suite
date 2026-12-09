use crate::internals::aob;

use super::{Defaults, InjectAt, Tweak, TweakConfig};

const DEV_MODE_DEFAULTS: Defaults<bool> = Defaults::new(false, false);

pub struct DevModeTweak;

impl TweakConfig for DevModeTweak {
    const CONFIG_ID: &'static str = "dev_mode_tweak";
}

impl Tweak for DevModeTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        #[rustfmt::skip]
        let inject = builder.injection(
            // dev id check
            &aob::DEV_ID_CHECK,
            // replace the JZ (the pattern's last instruction) with JNZ
            vec![0x75],
            InjectAt::EndOffset(-1),
        )?;

        builder
            .toggle("Dev Mode (reload main menu)", DEV_MODE_DEFAULTS)
            .tooltip("Enables developer tools on the main menu.\nOpen a save then quit to menu to reload.")
            .config_key("dev_mode")
            .injection(inject, false)
            .build()?;

        Ok(Self)
    }
}
