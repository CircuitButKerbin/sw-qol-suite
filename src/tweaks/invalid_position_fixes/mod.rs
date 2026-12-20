//! Invalid Position Fixes: the game's crashes, hangs and stuck states when the player is sent to
//! an invalid position (NaN) or an extremely far out-of-bounds one (SWQ-25, SWQ-30).
//!
//! One toggle for all of them; each submodule adds its own hooks to it:
//!
//! - [`stuck_bodies`]: a body Bullet took out of the simulation for a NaN position is put back
//!   when the game moves it somewhere valid.
//! - [`stop_on_respawn`]: a respawned or teleported character no longer keeps its speed.
//! - [`mission_move`]: no crash moving mission objects that lost their physics (a stalled
//!   respawn's backlog).
//! - [`world_wrap`]: the world no longer wraps back and forth for ever.
//! - [`far_position`]: no crash or hang with the player billions of metres out.

mod far_position;
mod mission_move;
mod stop_on_respawn;
mod stuck_bodies;
mod world_wrap;

use super::{Defaults, Tweak, TweakConfig};

const DEFAULTS: Defaults<bool> = Defaults::new(true, false);

pub struct InvalidPositionFixesTweak;

impl TweakConfig for InvalidPositionFixesTweak {
    const CONFIG_ID: &'static str = "invalid_position_fixes";
}

impl Tweak for InvalidPositionFixesTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let toggle = builder
            .toggle("Invalid Position Fixes", DEFAULTS)
            .tooltip(
                "Collection of fixes to prevent crashes when the player is sent to an invalid position\n\
                 (NaN), or an extremely far out-of-bounds position.",
            )
            .config_key("enabled");
        let toggle = stuck_bodies::patch(toggle)?;
        let toggle = stop_on_respawn::patch(toggle)?;
        let toggle = mission_move::patch(toggle)?;
        let toggle = world_wrap::patch(toggle)?;
        let toggle = far_position::patch(toggle)?;
        toggle.build()?;
        Ok(Self)
    }
}
