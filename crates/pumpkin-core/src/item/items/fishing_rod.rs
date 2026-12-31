use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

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

struct CastGuard<'a> {
    slot: &'a AtomicI32,
    expected: i32,
    active: bool,
}

impl<'a> CastGuard<'a> {
    fn acquire(slot: &'a AtomicI32) -> Option<Self> {
        slot.compare_exchange(
            -1,
            FishingRodItem::CAST_IN_PROGRESS,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .ok()
        .map(|_| Self {
            slot,
            expected: FishingRodItem::CAST_IN_PROGRESS,
            active: true,
        })
    }

    fn commit(&mut self, bobber_id: i32) -> bool {
        if self
            .slot
            .compare_exchange(
                self.expected,
                bobber_id,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            self.expected = bobber_id;
            true
        } else {
            false
        }
    }

    fn disarm(mut self) {
        self.active = false;
    }
}

impl Drop for CastGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ =
                self.slot
                    .compare_exchange(self.expected, -1, Ordering::AcqRel, Ordering::Acquire);
        }
    }
}

pub struct FishingRodItem;

impl FishingRodItem {
    /// Held in `Player::fishing_bobber` while the Fishing event is dispatched, so a listener
    /// that uses the rod again cannot start a second cast.
    const CAST_IN_PROGRESS: i32 = -2;

    const fn hand_equipment_slot(hand: Hand) -> EquipmentSlot {
        match hand {
            Hand::Right => EquipmentSlot::MAIN_HAND,
            Hand::Left => EquipmentSlot::OFF_HAND,
        }
    }

    /// Returns whether a bobber was cast.
    fn cast(player: &Player, yaw: f32, pitch: f32, hand: Hand) -> bool {
        let Some(guard) = CastGuard::acquire(&player.fishing_bobber) else {
            return false;
        };
        Self::reserved_cast(player, yaw, pitch, hand, guard)
    }

    fn reserved_cast(
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: Hand,
        mut guard: CastGuard<'_>,
    ) -> bool {
        let world = player.world();
        let player_pos = player.position();
        let equipment_slot = Self::hand_equipment_slot(hand);
        let Some(slot_index) = player.inventory().equipment_slot_index(&equipment_slot) else {
            return false;
        };
        let rod = player.inventory().get_slot(slot_index);
        if rod.is_empty() || rod.item.id != Item::FISHING_ROD.id {
            return false;
        }
        let lure_speed =
            (EnchantmentHelper::modify_fishing_time_reduction(&rod, 0.0) * 20.0) as i32;
        let luck = EnchantmentHelper::modify_fishing_luck_bonus(&rod, 0.0) as i32;
        let bobber_entity = Entity::new(world.clone(), player_pos, &EntityType::FISHING_BOBBER);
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

        let is_cast_valid = || {
            if !Arc::ptr_eq(&world, &player.world())
                || player.position() != player_pos
                || player.inventory().equipment_slot_index(&equipment_slot) != Some(slot_index)
            {
                return false;
            }
            let current_rod = player.inventory().get_slot(slot_index);
            !current_rod.is_empty()
                && current_rod.item.id == Item::FISHING_ROD.id
                && current_rod.are_items_and_components_equal(&rod)
        };
        if !is_cast_valid() {
            return false;
        }

        let bobber_id = bobber.entity.entity_id;
        let bobber_arc: Arc<FishingBobberEntity> = Arc::new(bobber);
        if !world.spawn_entity_with(bobber_arc.clone(), || {
            is_cast_valid() && guard.commit(bobber_id)
        }) {
            return false;
        }
        guard.disarm();
        world.play_sound_fine(
            Sound::EntityFishingBobberThrow,
            SoundCategory::Neutral,
            &player_pos,
            0.5,
            0.4 / (rand::random::<f32>() * 0.4 + 0.8),
        );
        apply_on_projectile_spawned(&bobber_arc.entity, &rod, None, None);
        player.increment_stat(StatisticCategory::Used, i32::from(Item::FISHING_ROD.id), 1);
        player
            .living_entity
            .cause_use_vibration(&rod, GameEvent::ItemInteractStart);
        true
    }

    fn reel_in(player: &Player, bobber_id: i32, rod: &ItemStack, hand: Hand) -> bool {
        let world = player.world();
        let mut damage = 0;
        if let Some(bobber_base) = world.get_entity_by_id(bobber_id) {
            if let Some(bobber) = bobber_base.cast_any().downcast_ref::<FishingBobberEntity>() {
                let Some(reeled_damage) = bobber.try_reel_in(player, rod, hand) else {
                    return false;
                };
                damage = reeled_damage;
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
            let slot = Self::hand_equipment_slot(hand);
            if let Some(slot_index) = player.inventory().equipment_slot_index(&slot)
                && player
                    .inventory()
                    .get_slot(slot_index)
                    .are_items_and_components_equal(rod)
            {
                player.damage_item_in_slot(&slot, damage);
            }
        }

        if Arc::ptr_eq(&world, &player.world()) {
            world.play_sound_fine(
                Sound::EntityFishingBobberRetrieve,
                SoundCategory::Neutral,
                &player.position(),
                1.0,
                0.4 / (rand::random::<f32>() * 0.4 + 0.8),
            );
        }
        player
            .living_entity
            .cause_use_vibration(rod, GameEvent::ItemInteractFinish);
        true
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
                Self::reel_in(player, bobber_id, &rod, hand)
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
    use crate::entity::ai::test_support::{java_sound_recipient, server, world_in_dimension};
    use crate::plugin::api::events::EventPriority;
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use crate::plugin::{BoxFuture, EventRwHandler};
    use crate::server::Server;
    use pumpkin_data::data_component_impl::{DamageImpl, UseCooldownImpl};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::atomic::AtomicBool;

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

    struct FishingCallback<F: Fn(&Arc<Server>, &mut PlayerFishEvent) + Send + Sync + 'static>(F);

    impl<F: Fn(&Arc<Server>, &mut PlayerFishEvent) + Send + Sync + 'static>
        EventRwHandler<PlayerFishEvent> for FishingCallback<F>
    {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerFishEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.state == PlayerFishState::Fishing {
                    (self.0)(server, event);
                }
            })
        }
    }

    struct EntitySpawnCanceller;

    impl EventRwHandler<EntitySpawnEvent> for EntitySpawnCanceller {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = true;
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cast_rejects_mutated_slot_rod_position_or_world()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let other_folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let nether = world_in_dimension(&other_folder, Dimension::THE_NETHER);
        assert!(!Arc::ptr_eq(&world, &nether));
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;

        let mode = Arc::new(AtomicI32::new(0));
        let listener_mode = mode.clone();
        let listener_nether = nether.clone();
        server.plugin_manager.register_blocking(
            Arc::new(FishingCallback(move |_server, event| {
                match listener_mode.load(Ordering::Relaxed) {
                    // Swap hotbar slot to another slot that also holds an identical fishing rod.
                    0 => event.player.inventory.set_selected_slot(1),
                    // Mutate rod components in the original slot.
                    1 => {
                        let mut damaged = ItemStack::new(1, &Item::FISHING_ROD);
                        damaged.set_data_component(DamageImpl { damage: 5 });
                        event.player.inventory.set_slot(0, damaged);
                    }
                    // Move the player within the same world.
                    2 => event
                        .player
                        .living_entity
                        .entity
                        .set_pos(Vector3::new(10.0, 64.0, 0.0)),
                    // Move the player to a different world.
                    3 => event
                        .player
                        .living_entity
                        .entity
                        .world
                        .store(listener_nether.clone()),
                    _ => {}
                }
            })),
            EventPriority::Normal,
            None,
        );

        for case in 0..4 {
            mode.store(case, Ordering::Relaxed);
            player.living_entity.entity.world.store(world.clone());
            player
                .living_entity
                .entity
                .set_pos(Vector3::new(0.0, 64.0, 0.0));
            player.inventory.set_selected_slot(0);
            player
                .inventory
                .set_slot(0, ItemStack::new(1, &Item::FISHING_ROD));
            player
                .inventory
                .set_slot(1, ItemStack::new(1, &Item::FISHING_ROD));

            let used = FishingRodItem.normal_use_with_hand_result(
                &Item::FISHING_ROD,
                &player,
                0.0,
                0.0,
                Hand::Right,
            );
            assert!(!used, "case {case} should reject cast");
            assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);
            assert!(
                !world
                    .entities
                    .load()
                    .iter()
                    .any(|e| e.get_entity().entity_type == &EntityType::FISHING_BOBBER),
                "case {case} should not spawn bobber"
            );
        }

        player.living_entity.entity.world.store(world.clone());
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_spawn_rejects_cast_without_cooldown()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        let mut rod = ItemStack::new(1, &Item::FISHING_ROD);
        rod.set_data_component(UseCooldownImpl::new(5.0, None));
        player.inventory.set_stack_in_hand(Hand::Right, rod.clone());
        server.plugin_manager.register_blocking(
            Arc::new(EntitySpawnCanceller),
            EventPriority::Normal,
            None,
        );

        server
            .item_registry
            .on_use_with_rotation(&rod, &player, 0.0, 0.0, Hand::Right);

        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);
        assert!(!player.is_on_cooldown(Item::FISHING_ROD.registry_key));
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::FISHING_ROD.id)),
            0
        );
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unwinding_fishing_listener_releases_cast_reservation()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        player
            .inventory
            .set_stack_in_hand(Hand::Right, ItemStack::new(1, &Item::FISHING_ROD));

        let should_unwind = Arc::new(AtomicBool::new(true));
        let listener_unwind = should_unwind.clone();
        server.plugin_manager.register_blocking(
            Arc::new(FishingCallback(move |_server, _event| {
                if listener_unwind.swap(false, Ordering::AcqRel) {
                    std::panic::resume_unwind(Box::new("simulated Fishing listener unwind"));
                }
            })),
            EventPriority::Normal,
            None,
        );

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            FishingRodItem.normal_use_with_hand_result(
                &Item::FISHING_ROD,
                &player,
                0.0,
                0.0,
                Hand::Right,
            )
        }));
        assert!(result.is_err());
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);

        let used = FishingRodItem.normal_use_with_hand_result(
            &Item::FISHING_ROD,
            &player,
            0.0,
            0.0,
            Hand::Right,
        );
        assert!(used);
        assert!(player.fishing_bobber.load(Ordering::Relaxed) >= 0);
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }
}
