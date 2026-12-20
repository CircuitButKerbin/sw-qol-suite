//! Vanilla Bugfixes: fixes for bugs of the game's own that change a little of how it behaves
//! (SWQ-26, SWQ-35, SWQ-37).
//!
//! One toggle for all of them; each submodule adds its own hooks to it:
//!
//! - [`fast_join`]: no five-second freeze joining a server.
//! - [`cabin_air`]: the oxygen and temperature bars no longer flicker on in a fast sealed cabin.
//! - [`server_list`]: refreshing the Internet server list too quickly no longer empties it.

mod cabin_air;
mod fast_join;
mod server_list;

use super::{Defaults, Tweak, TweakConfig};

const DEFAULTS: Defaults<bool> = Defaults::new(true, false);

pub struct VanillaBugfixesTweak;

impl TweakConfig for VanillaBugfixesTweak {
    const CONFIG_ID: &'static str = "vanilla_bugfixes";
}

impl Tweak for VanillaBugfixesTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let toggle = builder
            .toggle("Vanilla Bugfixes", DEFAULTS)
            .tooltip(
                "Collection of tweaks that fix some vanilla bugs, but may slightly alter vanilla behavior.",
            )
            .config_key("enabled");
        let toggle = fast_join::patch(toggle)?;
        let toggle = cabin_air::patch(toggle)?;
        let toggle = server_list::patch(toggle)?;
        toggle.build()?;
        Ok(Self)
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        server_list::forget_pending();
        Ok(())
    }
}
