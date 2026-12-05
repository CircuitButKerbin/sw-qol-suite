use crate::internals::aob;

use super::{Defaults, InjectAt, Tweak, TweakConfig};

const SLEEP_DEFAULTS: Defaults<u8> = Defaults::new(0, 0x0A); // (0x0A == 10)

pub struct MapLagTweak;

impl TweakConfig for MapLagTweak {
    const CONFIG_ID: &'static str = "map_lag_tweak";
}

impl Tweak for MapLagTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Performance"));

        #[rustfmt::skip]
        let sleep_injection = builder.number_injection(
            // `Sleep(10)`
            &aob::MAP_SLEEP,
            InjectAt::StartOffset(1),
        )?;

        builder
            .slider(
                "Map Sleep (ms)",
                SLEEP_DEFAULTS,
                0,
                SLEEP_DEFAULTS.vanilla * 2,
            )
            .tooltip("Change the artificial delay in the map screen rendering")
            .config_key("sleep_ms")
            .injection(sleep_injection)
            .build()?;

        Ok(Self)
    }
}
