use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::enchantment::helper::EnchantmentHelper;
use crate::entity::Entity;
use crate::entity::player::Player;
use crate::entity::projectile::apply_on_projectile_spawned;
use crate::entity::projectile::fishing_bobber::FishingBobberEntity;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::plugin::player::fish::{PlayerFishEvent, PlayerFishState};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_util::Hand;

pub struct FishingRodItem;

impl FishingRodItem {
    /// Held in `Player::fishing_bobber` while the Fishing event is dispatched, so a listener
    /// that uses the rod again cannot start a second cast.
    const CAST_IN_PROGRESS: i32 = -2;

    /// Returns whether a bobber was cast.
    fn cast(player: &Player, yaw: f32, pitch: f32, hand: Hand) -> bool {
        if player
            .fishing_bobber
            .compare_exchange(
                -1,
                Self::CAST_IN_PROGRESS,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_err()
        {
            return false;
        }
        let cast = Self::reserved_cast(player, yaw, pitch, hand);
        if !cast {
            let _ = player.fishing_bobber.compare_exchange(
                Self::CAST_IN_PROGRESS,
                -1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        cast
    }

    fn reserved_cast(player: &Player, yaw: f32, pitch: f32, hand: Hand) -> bool {
        let world = player.world();
        let rod = player.inventory().get_stack_in_hand(hand);
        let lure_speed =
            (EnchantmentHelper::modify_fishing_time_reduction(&rod, 0.0) * 20.0) as i32;
        let luck = EnchantmentHelper::modify_fishing_luck_bonus(&rod, 0.0) as i32;
        let bobber_entity = Entity::new(
            world.clone(),
            player.position(),
            &EntityType::FISHING_BOBBER,
        );
        let bobber =
            FishingBobberEntity::new(bobber_entity, player, yaw, pitch, luck, lure_speed, hand);

        if let Some(server) = world.server.upgrade()
            && let Some(player_arc) = world.get_player_by_uuid(player.gameprofile.id)
        {
            let mut event = PlayerFishEvent::new(
                player_arc,
                None,
                bobber.entity.entity_uuid,
                String::new(),
                PlayerFishState::Fishing,
                hand,
                0,
            );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return false;
            }
        }

        world.play_sound_fine(
            Sound::EntityFishingBobberThrow,
            SoundCategory::Neutral,
            &player.position(),
            0.5,
            0.4 / (rand::random::<f32>() * 0.4 + 0.8),
        );
        let bobber_id = bobber.entity.entity_id;
        if player
            .fishing_bobber
            .compare_exchange(
                Self::CAST_IN_PROGRESS,
                bobber_id,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_err()
        {
            return false;
        }
        let bobber_arc: Arc<FishingBobberEntity> = Arc::new(bobber);
        if world.spawn_entity(bobber_arc.clone()) {
            apply_on_projectile_spawned(&bobber_arc.entity, &rod, None, None);
            player.increment_stat(StatisticCategory::Used, i32::from(Item::FISHING_ROD.id), 1);
        } else {
            let _ = player.fishing_bobber.compare_exchange(
                bobber_id,
                -1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        player
            .living_entity
            .cause_use_vibration(&rod, GameEvent::ItemInteractStart);
        true
    }

    fn reel_in(player: &Player, bobber_id: i32, rod: &ItemStack, hand: Hand) {
        let world = player.world();
        let mut damage = 0;
        if let Some(bobber_base) = world.get_entity_by_id(bobber_id) {
            if let Some(bobber) = bobber_base.cast_any().downcast_ref::<FishingBobberEntity>() {
                damage = bobber.reel_in(player, rod, hand);
            } else {
                let _ = player.fishing_bobber.compare_exchange(
                    bobber_id,
                    -1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
        } else {
            let _ = player.fishing_bobber.compare_exchange(
                bobber_id,
                -1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }

        if damage > 0 {
            let slot = match hand {
                Hand::Right => EquipmentSlot::MAIN_HAND,
                Hand::Left => EquipmentSlot::OFF_HAND,
            };
            if let Some(slot_index) = player.inventory().equipment_slot_index(&slot)
                && player
                    .inventory()
                    .get_slot(slot_index)
                    .are_items_and_components_equal(rod)
            {
                player.damage_item_in_slot(&slot, damage);
            }
        }

        world.play_sound_fine(
            Sound::EntityFishingBobberRetrieve,
            SoundCategory::Neutral,
            &player.position(),
            1.0,
            0.4 / (rand::random::<f32>() * 0.4 + 0.8),
        );
        player
            .living_entity
            .cause_use_vibration(rod, GameEvent::ItemInteractFinish);
    }
}

impl ItemMetadata for FishingRodItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::FISHING_ROD.id])
    }
}

impl ItemBehaviour for FishingRodItem {
    fn normal_use(&self, item: &Item, player: &Player) {
        let (yaw, pitch) = player.rotation();
        self.normal_use_with_hand(item, player, yaw, pitch, Hand::Right);
    }

    fn normal_use_with_hand(&self, item: &Item, player: &Player, yaw: f32, pitch: f32, hand: Hand) {
        let _ = self.normal_use_with_hand_result(item, player, yaw, pitch, hand);
    }

    fn normal_use_with_hand_result(
        &self,
        _item: &Item,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: Hand,
    ) -> bool {
        match player.fishing_bobber.load(Ordering::Relaxed) {
            -1 => Self::cast(player, yaw, pitch, hand),
            // A Fishing listener used the rod while its own cast is still being decided.
            Self::CAST_IN_PROGRESS => false,
            bobber_id => {
                let rod = player.inventory().get_stack_in_hand(hand);
                Self::reel_in(player, bobber_id, &rod, hand);
                true
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::EntityBase;
    use crate::entity::ai::test_support::{java_sound_recipient, server};
    use crate::plugin::api::events::EventPriority;
    use crate::plugin::{BoxFuture, EventRwHandler};
    use crate::server::Server;
    use pumpkin_data::dimension::Dimension;

    struct FishingCanceller;

    impl EventRwHandler<PlayerFishEvent> for FishingCanceller {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerFishEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.state == PlayerFishState::Fishing {
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn use_during_pending_cast_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        player
            .inventory
            .set_stack_in_hand(Hand::Right, ItemStack::new(1, &Item::FISHING_ROD));
        player
            .fishing_bobber
            .store(FishingRodItem::CAST_IN_PROGRESS, Ordering::Relaxed);

        let used = FishingRodItem.normal_use_with_hand_result(
            &Item::FISHING_ROD,
            &player,
            0.0,
            0.0,
            Hand::Right,
        );

        assert!(!used);
        assert_eq!(
            player.fishing_bobber.load(Ordering::Relaxed),
            FishingRodItem::CAST_IN_PROGRESS
        );
        assert!(
            !world
                .entities
                .load()
                .iter()
                .any(|entity| { entity.get_entity().entity_type == &EntityType::FISHING_BOBBER })
        );
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_cast_releases_reservation() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        player
            .inventory
            .set_stack_in_hand(Hand::Right, ItemStack::new(1, &Item::FISHING_ROD));
        server.plugin_manager.register_blocking(
            Arc::new(FishingCanceller),
            EventPriority::Normal,
            None,
        );

        let used = FishingRodItem.normal_use_with_hand_result(
            &Item::FISHING_ROD,
            &player,
            0.0,
            0.0,
            Hand::Right,
        );

        assert!(!used);
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }
}
