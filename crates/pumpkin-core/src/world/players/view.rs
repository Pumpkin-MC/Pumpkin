//! The chunks and entities a player sees when entering a `World`.

use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::net::ClientPlatform;
use crate::world::World;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl World {
    // A kick can be cancelled, so check the destination before detaching from the old world.
    pub(crate) async fn can_enter_chunk(&self, player: &Player, position: Vector3<f64>) -> bool {
        let chunk = BlockPos::floored_v(position).chunk_position();
        let needs_region = self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
            && self.regions().region_at(chunk).is_none();
        (!matches!(player.client.as_ref(), ClientPlatform::Java(_)) && !needs_region)
            || self
                .level
                .try_get_or_fetch_chunk(chunk, |_| ())
                .await
                .is_some()
    }

    /// Sends the centre chunk ahead of the teleport and records it as held.
    pub async fn send_center_chunk(&self, player: &Player) -> bool {
        let ClientPlatform::Java(java_client) = player.client.as_ref() else {
            return true;
        };
        let center_chunk = player.get_entity().chunk_pos.load();
        let epoch = player.chunk_send_epoch.load(Ordering::Relaxed);
        let Some(chunk) = self
            .level
            .try_get_or_fetch_chunk(center_chunk, Arc::clone)
            .await
        else {
            player.kick(
                crate::net::DisconnectReason::Kicked,
                &TextComponent::text("Could not load the destination chunk."),
            );
            return false;
        };
        // A cancelled or deferred center send keeps the chunk pending. The batch path
        // fires `ChunkSend` again and parks the chunk for a later retry if cancelled there.
        // During a world transfer, a packet callback can need one of the
        // same regions. Let the regular chunk sender handle the center chunk
        // after the transfer releases them.
        if pumpkin_scheduler::RegionContext::current().is_none()
            && java_client
                .send_chunks(&[chunk])
                .await
                .sent
                .contains(&center_chunk)
        {
            let mut sender = player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A world change resets the sender under this lock, after bumping the epoch,
            // so the chunk of the old world is not recorded in the new world's sender
            if player.chunk_send_epoch.load(Ordering::Relaxed) == epoch {
                sender.mark_sent_out_of_band(center_chunk);
            }
        }
        true
    }

    /// Must only be called after the player's own `CLogin` packet has been sent.
    pub fn pair_new_player_with_tracked_entities(&self, player: &Arc<Player>) {
        self.entity_tracker
            .pair_new_player_with_tracked_entities(player, self);
    }
}
