use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::entity::Entity;
use crate::entity::player::Player;
use crate::entity::projectile::fishing_bobber::FishingBobberEntity;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::plugin::player::fish::{PlayerFishEvent, PlayerFishState};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_util::Hand;
use pumpkin_util::math::vector3::Vector3;

pub struct FishingRodItem;

impl FishingRodItem {
    fn hand_equipment_slot(hand: Hand) -> EquipmentSlot {
        if hand == Hand::Left {
            EquipmentSlot::OFF_HAND
        } else {
            EquipmentSlot::MAIN_HAND
        }
    }

    fn cast(item: &Item, player: &Player, yaw: f32, pitch: f32, hand: Hand) -> bool {
        let world = player.world();
        let equipment_slot = Self::hand_equipment_slot(hand);
        let Some(slot_index) = player.inventory().equipment_slot_index(&equipment_slot) else {
            return false;
        };
        let rod = player.inventory().get_slot(slot_index);
        let time_reduction =
            (crate::enchantment::helper::EnchantmentHelper::modify_fishing_time_reduction(
                &rod, 0.0,
            ) * 20.0) as i32;
        let player_pos = player.position();
        let y_angle = -yaw.to_radians() - std::f32::consts::PI;
        let x_angle = -pitch.to_radians();
        let y_cos = y_angle.cos();
        let y_sin = y_angle.sin();
        let x_cos = -x_angle.cos();
        let x_sin = x_angle.sin();
        let spawn_pos = Vector3::new(
            player_pos.x - f64::from(y_sin) * 0.3,
            player.eye_position().y,
            player_pos.z - f64::from(y_cos) * 0.3,
        );
        let bobber_entity = Entity::new(world.clone(), spawn_pos, &EntityType::FISHING_BOBBER);
        let bobber = FishingBobberEntity::new_with_rod(bobber_entity, player, time_reduction, hand);
        bobber.entity.pos.store(spawn_pos);

        if let Some(server) = world.server.upgrade()
            && let Some(player_arc) = world.get_player_by_uuid(player.gameprofile.id)
        {
            let mut fish_event = PlayerFishEvent::new(
                player_arc,
                None,
                bobber.entity.entity_uuid,
                String::new(),
                PlayerFishState::Fishing,
                hand,
                0,
            );
            fish_event = server.plugin_manager.fire_blocking(&server, fish_event);
            if fish_event.cancelled {
                return false;
            }
        }

        let current_rod = player.inventory().get_slot(slot_index);
        if !Arc::ptr_eq(&world, &player.world())
            || player.position() != player_pos
            || player.fishing_bobber.load(Ordering::Relaxed) != -1
            || player.inventory().equipment_slot_index(&equipment_slot) != Some(slot_index)
            || current_rod.is_empty()
            || current_rod.item != item
            || !current_rod.are_items_and_components_equal(&rod)
        {
            return false;
        }

        let dir = Vector3::new(
            f64::from(-y_sin),
            f64::from((-(x_sin / x_cos)).clamp(-5.0, 5.0)),
            f64::from(-y_cos),
        );
        let dist = dir.length();
        let triangle = || 0.5 + 0.010_336_5 * (rand::random::<f64>() - rand::random::<f64>());
        let velocity = dir.multiply(
            0.6 / dist + triangle(),
            0.6 / dist + triangle(),
            0.6 / dist + triangle(),
        );
        bobber.entity.velocity.store(velocity);

        let bobber_id = bobber.entity.entity_id;
        let bobber_arc: Arc<FishingBobberEntity> = Arc::new(bobber);
        if !world.spawn_entity(bobber_arc) {
            return false;
        }

        player.fishing_bobber.store(bobber_id, Ordering::Relaxed);
        world.play_sound_fine(
            Sound::EntityFishingBobberThrow,
            SoundCategory::Neutral,
            &player_pos,
            0.5,
            0.4 / (rand::random::<f32>() * 0.4 + 0.8),
        );

        player.increment_stat(StatisticCategory::Used, i32::from(item.id), 1);
        true
    }

    fn reel_in(player: &Player, bobber_id: i32, hand: Hand) -> bool {
        let world = player.world();
        let equipment_slot = Self::hand_equipment_slot(hand);
        let slot_index = player.inventory().equipment_slot_index(&equipment_slot);
        let rod = slot_index.map_or_else(
            || player.inventory().get_stack_in_hand(hand),
            |index| player.inventory().get_slot(index),
        );
        let mut dmg = 0;
        if let Some(bobber_base) = world.get_entity_by_id(bobber_id) {
            if let Some(bobber) = bobber_base.cast_any().downcast_ref::<FishingBobberEntity>() {
                let Some(reel_dmg) = bobber.reel_in(player, &rod, hand) else {
                    return false;
                };
                dmg = reel_dmg;
            }
            bobber_base.get_entity().remove();
        }
        // Only clear this bobber; a listener may have cast a new one meanwhile.
        let _ = player.fishing_bobber.compare_exchange(
            bobber_id,
            -1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );

        if dmg > 0
            && let Some(slot_index) = slot_index
            && !rod.is_empty()
            && player
                .inventory()
                .get_slot(slot_index)
                .are_items_and_components_equal(&rod)
        {
            player.damage_item_in_inventory_slot(slot_index, dmg);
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
        item: &Item,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: Hand,
    ) -> bool {
        let bobber_id = player.fishing_bobber.load(Ordering::Relaxed);
        if bobber_id == -1 {
            Self::cast(item, player, yaw, pitch, hand)
        } else {
            Self::reel_in(player, bobber_id, hand)
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
