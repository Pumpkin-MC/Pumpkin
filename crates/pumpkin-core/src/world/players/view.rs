//! The chunks and entities a player sees when entering a `World`.

use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::net::ClientPlatform;
use crate::net::chunk_sender::CenterChunkReservation;
use crate::server::Server;
use crate::world::{World, chunker, entity_tracker};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk_system::ChunkPos;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use tracing::debug;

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

    /// Sends the center chunk before teleporting the player. A teleport from a packet
    /// callback leaves the new center for the next batch.
    pub async fn send_center_chunk(&self, player: &Player) -> bool {
        let Some(client) = player.client.java() else {
            return true;
        };
        let connection = client.player.load_full();
        let Some(owner) = connection
            .as_ref()
            .as_ref()
            .filter(|owner| std::ptr::eq(owner.as_ref(), player))
        else {
            return false;
        };
        let Some(center) = CenterChunkReservation::reserve_if_idle(owner) else {
            return std::ptr::eq(player.world().as_ref(), self);
        };
        center.send(self).await
    }

    pub(in crate::world) async fn send_login_position(
        &self,
        player: &Arc<Player>,
        server: &Server,
        position: Vector3<f64>,
        yaw: f32,
        pitch: f32,
    ) -> bool {
        let visit = player.world_visit();
        let epoch = player.chunk_send_epoch.load(Relaxed);
        chunker::update_position(player);
        let center = player.get_entity().chunk_pos.load();
        let accepted = self.send_center_chunk(player).await;
        if player.client.closed()
            || server.stop_token.is_cancelled()
            || player.world_visit() != visit
            || !std::ptr::eq(player.world().as_ref(), self)
        {
            return false;
        }
        if player.chunk_send_epoch.load(Relaxed) == epoch {
            if !accepted {
                return false;
            }
            debug!("Sending player teleport to {}", player.gameprofile.name);
            player.request_teleport(position, yaw, pitch);
        }
        // A plugin can redirect every send. Update the view without retrying the teleport.
        if player.watched_section.load().center != player.get_entity().chunk_pos.load() {
            chunker::update_position(player);
        }
        self.pair_login_chunk(player, center).await && player.world_visit() == visit
    }

    // The center arrives before the first batch, so pairing must wait for pending moves.
    pub(in crate::world) async fn pair_login_chunk(
        &self,
        player: &Arc<Player>,
        center: ChunkPos,
    ) -> bool {
        let world = player.world();
        if !std::ptr::eq(world.as_ref(), self) {
            return false;
        }
        if player
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_chunk_ready(&center)
        {
            Player::pair_delivered_chunks(&world, player.clone(), vec![center]).await;
        }
        !player.client.closed() && entity_tracker::TrackingBatch::current_player(self, player)
    }

    /// Must only be called after the player's own `CLogin` packet has been sent.
    pub fn pair_new_player_with_tracked_entities(&self, player: &Arc<Player>) {
        self.entity_tracker
            .pair_new_player_with_tracked_entities(player, self);
    }
}
