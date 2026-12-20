// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{ActorUniqueID, BossBarColor, BossBarOverlay, BossEventUpdateType},
    serial::{PacketRead, PacketWrite},
};

/// Sent by the server to make a specific 'boss event' occur in the world.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/boss-event-packet/>
#[derive(PacketWrite, PacketRead, Clone, Debug, PartialEq)]
#[packet(74)]
pub struct BBossEvent {
    /// The unique ID of the boss entity that the boss event sent involves.
    pub target_actor_id: ActorUniqueID,
    /// The type of the event.
    pub event_type: BossEventUpdateType,
    /// The name shown above the boss bar.
    #[serial(max_length = 256)]
    pub name: String,
    /// Filtered version of `name` with profanity removed.
    #[serial(max_length = 256)]
    pub filtered_name: String,
    /// The percentage of health shown in the boss bar (0.0 - 1.0).
    pub health_percent: f32,
    /// The colour of the boss bar.
    pub color: BossBarColor,
    /// The overlay of the boss bar.
    pub overlay: BossBarOverlay,
}

impl BBossEvent {
    #[must_use]
    pub fn show(
        target_actor_id: ActorUniqueID,
        title: impl Into<String>,
        health_percent: f32,
        color: BossBarColor,
        overlay: BossBarOverlay,
    ) -> Self {
        let name = title.into();
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::Show,
            filtered_name: name.clone(),
            name,
            health_percent,
            color,
            overlay,
        }
    }

    #[must_use]
    pub const fn register_player(target_actor_id: ActorUniqueID) -> Self {
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::RegisterPlayer,
            name: String::new(),
            filtered_name: String::new(),
            health_percent: 0.0,
            color: BossBarColor::Pink,
            overlay: BossBarOverlay::Progress,
        }
    }

    #[must_use]
    pub const fn hide(target_actor_id: ActorUniqueID) -> Self {
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::Hide,
            name: String::new(),
            filtered_name: String::new(),
            health_percent: 0.0,
            color: BossBarColor::Pink,
            overlay: BossBarOverlay::Progress,
        }
    }

    #[must_use]
    pub const fn unregister_player(target_actor_id: ActorUniqueID) -> Self {
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::UnregisterPlayer,
            name: String::new(),
            filtered_name: String::new(),
            health_percent: 0.0,
            color: BossBarColor::Pink,
            overlay: BossBarOverlay::Progress,
        }
    }

    #[must_use]
    pub const fn update_health(target_actor_id: ActorUniqueID, health_percent: f32) -> Self {
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::HealthPercentage,
            name: String::new(),
            filtered_name: String::new(),
            health_percent,
            color: BossBarColor::Pink,
            overlay: BossBarOverlay::Progress,
        }
    }

    #[must_use]
    pub fn update_title(target_actor_id: ActorUniqueID, title: impl Into<String>) -> Self {
        let name = title.into();
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::Title,
            filtered_name: name.clone(),
            name,
            health_percent: 0.0,
            color: BossBarColor::Pink,
            overlay: BossBarOverlay::Progress,
        }
    }

    #[must_use]
    pub const fn update_properties(
        target_actor_id: ActorUniqueID,
        color: BossBarColor,
        overlay: BossBarOverlay,
    ) -> Self {
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::AppearanceProperties,
            name: String::new(),
            filtered_name: String::new(),
            health_percent: 0.0,
            color,
            overlay,
        }
    }

    #[must_use]
    pub const fn update_texture(
        target_actor_id: ActorUniqueID,
        color: BossBarColor,
        overlay: BossBarOverlay,
    ) -> Self {
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::Texture,
            name: String::new(),
            filtered_name: String::new(),
            health_percent: 0.0,
            color,
            overlay,
        }
    }

    #[must_use]
    pub const fn request(target_actor_id: ActorUniqueID) -> Self {
        Self {
            target_actor_id,
            event_type: BossEventUpdateType::Request,
            name: String::new(),
            filtered_name: String::new(),
            health_percent: 0.0,
            color: BossBarColor::Pink,
            overlay: BossBarOverlay::Progress,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boss_event_has_no_player_id() {
        let packet = BBossEvent::hide(ActorUniqueID(1));
        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();
        assert_eq!(bytes, [2, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
}
