use serde::{Deserialize, Serialize};

/// Configuration for collisions between entities.
#[derive(Deserialize, Serialize)]
#[serde(default)]
pub struct CollisionsConfig {
    /// Whether players push each other, as in vanilla.
    ///
    /// Off, two players that are in no team do not push each other. Java clients are told
    /// so with a team named `pumpkin:no_push`, whose collision rule is `pushOwnTeam`. Mobs
    /// and players still push each other, and a player in a team collides as that team's
    /// own rule says.
    pub player_collisions: bool,
}

impl Default for CollisionsConfig {
    fn default() -> Self {
        Self {
            player_collisions: true,
        }
    }
}
