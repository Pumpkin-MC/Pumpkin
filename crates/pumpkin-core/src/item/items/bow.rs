use std::any::Any;
use std::sync::atomic::Ordering;

use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::projectile::arrow::ArrowEntity;
use crate::entity::projectile::shooter_movement;
use crate::item::items::projectile_weapon::ProjectileWeaponItem;
use crate::item::{ItemBehaviour, ItemMetadata};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_protocol::IdOr;
use pumpkin_protocol::java::client::play::CSoundEffect;
use pumpkin_util::{GameMode, Hand};

pub struct BowItem;

impl ItemMetadata for BowItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::BOW.id])
    }
}

impl ItemBehaviour for BowItem {
    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        _yaw: f32,
        _pitch: f32,
        hand: Hand,
    ) {
        // Check if player has arrows (or is in creative mode)
        let has_arrows = Self::has_arrows(player);
        let gamemode = player.gamemode.load();

        if !has_arrows && gamemode != GameMode::Creative {
            return;
        }

        // Get the held item stack
        let stack = player.inventory.get_stack_in_hand(hand);

        // Start the bow drawing animation
        player
            .living_entity
            .set_active_hand(hand, stack, Self::USE_DURATION);
    }

    fn on_stopped_using(&self, stack: &ItemStack, player: &Player) {
        Self::release_bow(player, stack);
    }

    fn get_use_duration(&self) -> i32 {
        Self::USE_DURATION
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl BowItem {
    /// The maximum number of ticks a bow can be drawn for
    pub const USE_DURATION: i32 = 72000;
    const MAX_DRAW_DURATION: f32 = 20.0;
    pub const ARROW_SPEED_MULTIPLIER: f32 = 3.0;

    const fn shot_rotation(pitch: f32, yaw: f32, angle: f32) -> (f32, f32) {
        (pitch, yaw + angle)
    }

    /// Called when the player releases the bow
    pub fn release_bow(player: &Player, weapon: &ItemStack) {
        // Get the used ticks
        let use_ticks = player.living_entity.item_use_time.load(Ordering::Relaxed);
        let use_ticks = Self::USE_DURATION - use_ticks;

        // Check minimum draw time
        if use_ticks < 3 {
            return;
        }

        // Check arrows again
        let arrow_slot = player.find_arrow();
        let gamemode = player.gamemode.load();

        if arrow_slot.is_none() && gamemode != GameMode::Creative {
            return;
        }

        let projectile = arrow_slot.map_or_else(
            || ItemStack::new(1, &Item::ARROW),
            |slot| {
                let stack = player.inventory.get_slot(slot);
                stack.copy_with_count(1)
            },
        );
        let infinite_projectile = projectile.item.id == Item::ARROW.id;

        // Calculate power and fire
        let power = Self::get_power_for_time(use_ticks);
        let is_creative = gamemode == GameMode::Creative;

        // Check for Infinity enchantment
        let has_infinity = weapon
            .get_data_component::<pumpkin_data::data_component_impl::EnchantmentsImpl>()
            .is_some_and(|enchantments| {
                enchantments
                    .enchantment
                    .iter()
                    .any(|(e, _)| **e == pumpkin_data::Enchantment::INFINITY)
            });

        let fired_projectiles = ProjectileWeaponItem::draw(weapon, &projectile, is_creative);
        if fired_projectiles.is_empty() {
            return;
        }

        let is_crit = (power - 1.0).abs() < f32::EPSILON;
        Self::shoot(player, weapon, &fired_projectiles, power, 1.0, is_crit);

        // Consume arrow (if not creative and no Infinity)
        if let Some(slot) = arrow_slot
            && !is_creative
            && !(has_infinity && infinite_projectile)
        {
            player.consume_arrow(slot);
        }

        // Damage bow
        let active_hand = *player
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = if active_hand == Some(Hand::Left) {
            pumpkin_data::data_component_impl::EquipmentSlot::OFF_HAND
        } else {
            pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND
        };
        player.damage_item_in_slot(&slot, 1);
        player.increment_stat(StatisticCategory::Used, i32::from(weapon.item.id), 1);
    }

    /// Check if player has arrows in their inventory
    fn has_arrows(player: &Player) -> bool {
        player.find_arrow().is_some()
    }

    /// Calculate the power/charge of the bow based on time held
    #[must_use]
    pub fn get_power_for_time(time_held: i32) -> f32 {
        let mut power = time_held as f32 / Self::MAX_DRAW_DURATION;
        power = (power * power + power * 2.0) / 3.0;
        if power > 1.0 {
            power = 1.0;
        }
        power
    }

    /// Creates projectile matching vanilla `ProjectileWeaponItem::createProjectile`.
    pub fn create_projectile(
        player: &Player,
        weapon: &ItemStack,
        projectile: &ItemStack,
        is_crit: bool,
    ) -> ArrowEntity {
        let world = player.world();
        let is_creative = player.gamemode.load() == GameMode::Creative;
        ProjectileWeaponItem::create_projectile(
            world,
            player.get_entity(),
            weapon,
            projectile,
            is_crit,
            is_creative,
        )
    }

    /// Shoot projectile matching vanilla `ProjectileWeaponItem::shoot`.
    pub fn shoot(
        player: &Player,
        weapon: &ItemStack,
        projectiles: &[ItemStack],
        power: f32,
        uncertainty: f32,
        is_crit: bool,
    ) {
        if power < 0.1 || projectiles.is_empty() {
            return;
        }

        let world = player.world();
        let is_creative = player.gamemode.load() == GameMode::Creative;
        let speed = power * ProjectileWeaponItem::ARROW_SPEED_MULTIPLIER;

        ProjectileWeaponItem::shoot_projectiles(
            &world,
            player.get_entity(),
            weapon,
            projectiles,
            speed,
            uncertainty,
            is_crit,
            is_creative,
            Self::shot_rotation,
            shooter_movement(player.get_entity()),
        );

        let sound_pitch = 1.0 / (rand::random::<f32>() * 0.4 + 1.2) + power * 0.5;
        let sound_packet = CSoundEffect::new(
            IdOr::Id(Sound::EntityArrowShoot as u16),
            SoundCategory::Players,
            &player.position(),
            1.0,
            sound_pitch,
            0,
        );
        let chunk_pos = player.get_entity().chunk_pos.load();
        world.broadcast_to_chunk(chunk_pos, &sound_packet);
    }

    /// Fire an arrow from the bow with explicit critical flag
    pub fn fire_arrow_with_crit(
        player: &Player,
        power: f32,
        projectile: &ItemStack,
        is_crit: bool,
    ) {
        let held = player.inventory().held_item();
        Self::shoot(
            player,
            &held,
            std::slice::from_ref(projectile),
            power,
            1.0,
            is_crit,
        );
    }

    /// Fire an arrow from the bow
    pub fn fire_arrow(player: &Player, power: f32, projectile: &ItemStack) {
        Self::fire_arrow_with_crit(player, power, projectile, power >= 1.0);
    }
}
