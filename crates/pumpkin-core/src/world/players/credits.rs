//! Takes players out of the `World` while they watch the end credits.

use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::world::{PlayerRegistry, World};
use arc_swap::ArcSwap;
use pumpkin_protocol::bedrock::client::remove_actor::CRemoveActor;
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::java::client::play::CRemoveEntities;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl World {
    pub(in crate::world) fn take_from_list(
        list: &ArcSwap<PlayerRegistry>,
        player: &Player,
    ) -> Option<Arc<Player>> {
        let mut removed = None;
        list.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            removed = new_list
                .iter()
                .position(|p| p.gameprofile.id == player.gameprofile.id)
                .map(|pos| new_list.remove(pos));
            new_list
        });
        removed
    }

    /// Vanilla `ServerPlayer.showEndCredits` -> `removePlayerImmediately`: the player
    /// leaves the level for the credits, but keeps its tab list entry. Returns false if
    /// it was not in this world.
    pub fn take_player_out_for_credits(&self, player: &Arc<Player>) -> bool {
        // Keep the region membership until the client ends the credits or disconnects.
        let player = {
            let _registration = self
                .entity_registration
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(player) = Self::take_from_list(&self.players, player) else {
                return false;
            };
            self.players_in_credits.rcu(|current_list| {
                let mut new_list = (**current_list).clone();
                new_list.push(player.clone());
                new_list
            });
            player
        };
        self.entity_tracker
            .remove_entity(player.as_ref() as &dyn EntityBase, self);
        self.broadcast_editioned(
            &CRemoveEntities::new(&[player.entity_id().into()]),
            &CRemoveActor::new(VarLong(i64::from(player.entity_id()))),
        );
        true
    }

    /// Puts a player watching the credits back into this world where it stands, when
    /// the credits did not take it elsewhere. Returns false if it was not watching them.
    pub fn bring_back_from_credits(&self, player: &Arc<Player>) -> bool {
        {
            let _registration = self
                .entity_registration
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.leave_credits(player) {
                return false;
            }
            self.players.rcu(|current_list| {
                let mut new_list = (**current_list).clone();
                new_list.push(player.clone());
                new_list
            })
        };
        self.add_arriving_player(player);
        if player
            .living_entity
            .has_effect(&pumpkin_data::effect::StatusEffect::HERO_OF_THE_VILLAGE)
        {
            self.mark_hero_of_village_active();
        }
        // Leaving the level dropped every entity from its client.
        self.pair_new_player_with_tracked_entities(player);
        true
    }

    /// Takes `player` off the credits list; it no longer watches them.
    pub(in crate::world) fn leave_credits(&self, player: &Player) -> bool {
        let left = Self::take_from_list(&self.players_in_credits, player).is_some();
        if left {
            player.won_game.store(false, Ordering::Relaxed);
        }
        left
    }
}
