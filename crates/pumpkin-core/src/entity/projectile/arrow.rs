use crate::block::blocks::bubble_column;
use crate::enchantment::EnchantmentHelper;
use crate::entity::MoverType;
use crate::entity::player::advancement::predicate::KilledArrowVictim;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::projectile::owner::ProjectileOwner;
use crossbeam::atomic::AtomicCell;
use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, Ordering};

use crate::entity::projectile::ProjectileHit;
use crate::entity::projectile::abstract_arrow::{self, AbstractArrow, ArrowFlight};
use crate::entity::projectile_deflection::{ProjectileDeflection, deflect};
use crate::{
    entity::{Entity, EntityBase, living::LivingEntity, player::Player},
    server::Server,
};
use bytes::BufMut;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    IntangibleProjectileImpl, PotionContentsImpl, PotionDurationScaleImpl, StatusEffectInstance,
};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_protocol::java::client::play::{CEntityStatus, CGameEvent, GameEvent, Metadata};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::version::JavaMinecraftVersion;
use std::borrow::Cow;

/// Represents the pickup rules for arrows
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowPickup {
    Disallowed,
    Allowed,
    CreativeOnly,
}

impl ArrowPickup {
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            1 => Self::Allowed,
            2 => Self::CreativeOnly,
            _ => Self::Disallowed,
        }
    }

    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Disallowed => 0,
            Self::Allowed => 1,
            Self::CreativeOnly => 2,
        }
    }
}

pub struct ArrowEntity {
    pub entity: Entity,
    pub owner: ProjectileOwner,
    pub item_stack: RwLock<ItemStack>,
    pub base_damage: AtomicU64,
    pub pickup: AtomicCell<ArrowPickup>,
    pub is_critical: AtomicBool,
    pub pierce_level: AtomicU8,
    pub flight: ArrowFlight,
    pub weapon: RwLock<Option<ItemStack>>,
    pub sound_event: AtomicCell<Sound>,
    /// Remaining ticks of Glowing applied by a spectral arrow (`Duration` in NBT).
    pub duration: AtomicI32,
}

impl ArrowEntity {
    const ARROW_BASE_DAMAGE: f64 = 2.0;
    const WATER_INERTIA: f64 = 0.6;
    /// Seconds a flame arrow burns.
    const FLAME_SECONDS: f32 = 100.0;
    /// Seconds a burning arrow sets its target on fire.
    const IGNITE_SECONDS: f32 = 5.0;
    const DEFAULT_SPECTRAL_DURATION: i32 = 200;
    const EXPOSED_POTION_DECAY_TIME: u32 = 600;
    const NO_EFFECT_COLOR: i32 = -1;
    /// Vanilla `PotionContents.BASE_POTION_COLOR` (`0xFF385DC6`).
    const BASE_POTION_COLOR: i32 = -13_083_194;
    const EVENT_POTION_PUFF: i8 = 0;

    fn sanitize_pickup_stack(
        entity_type: &'static EntityType,
        item_stack: &ItemStack,
        pickup: &mut ArrowPickup,
    ) -> ItemStack {
        let mut stack = if item_stack.is_empty() {
            ItemStack::new(1, Self::default_item(entity_type))
        } else {
            item_stack.copy_with_count(1)
        };
        if stack
            .get_data_component::<IntangibleProjectileImpl>()
            .is_some()
        {
            stack
                .patch
                .retain(|(id, _)| *id != DataComponent::IntangibleProjectile);
            *pickup = ArrowPickup::CreativeOnly;
        }
        stack
    }

    pub fn new(entity: Entity, owner: Option<&Entity>) -> Self {
        let item_stack = ItemStack::new(1, Self::default_item(entity.entity_type));
        Self::new_with_item(entity, owner, &item_stack, ArrowPickup::Disallowed)
    }

    pub fn new_with_item(
        entity: Entity,
        owner: Option<&Entity>,
        item_stack: &ItemStack,
        mut pickup: ArrowPickup,
    ) -> Self {
        let clean_stack = Self::sanitize_pickup_stack(entity.entity_type, item_stack, &mut pickup);
        // AbstractArrow.setOwner runs after the intangible projectile component is applied.
        if owner.is_some_and(|e| e.entity_type == &EntityType::OMINOUS_ITEM_SPAWNER) {
            pickup = ArrowPickup::Disallowed;
        }
        Self {
            entity,
            owner: ProjectileOwner::new(owner).with_pickup_item(item_stack),
            item_stack: RwLock::new(clean_stack),
            base_damage: AtomicU64::new(Self::ARROW_BASE_DAMAGE.to_bits()),
            pickup: AtomicCell::new(pickup),
            is_critical: AtomicBool::new(false),
            pierce_level: AtomicU8::new(0),
            flight: ArrowFlight::new(),
            weapon: RwLock::new(None),
            sound_event: AtomicCell::new(Sound::EntityArrowHit),
            duration: AtomicI32::new(Self::DEFAULT_SPECTRAL_DURATION),
        }
    }

    pub fn new_shot(
        entity: Entity,
        shooter: &Entity,
        item_stack: &ItemStack,
        pickup: ArrowPickup,
    ) -> Self {
        let mut owner_pos = shooter.pos.load();
        owner_pos.y = owner_pos.y + f64::from(shooter.entity_dimension.load().eye_height) - 0.1;
        entity.set_pos(owner_pos);
        let launch_event =
            crate::plugin::api::events::entity::projectile_launch::ProjectileLaunchEvent::new(
                entity.entity_id,
                Some(shooter.entity_id),
            );
        if let Some(server) = entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, launch_event);
        }

        Self::new_with_item(entity, Some(shooter), item_stack, pickup)
    }

    pub fn new_shot_with_weapon(
        entity: Entity,
        shooter: &Entity,
        item_stack: &ItemStack,
        weapon: &ItemStack,
        pickup: ArrowPickup,
    ) -> Self {
        let arrow = Self::new_shot(entity, shooter, item_stack, pickup);
        if !weapon.is_empty() {
            let clean_weapon = weapon.copy_with_count(1);
            let pierce = EnchantmentHelper::process_projectile_piercing(&clean_weapon, 0);
            if pierce > 0 {
                arrow.set_pierce_level(pierce);
            }
            *arrow
                .weapon
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(clean_weapon);
        }
        arrow
    }

    pub fn set_sound_event(&self, sound: Sound) {
        self.sound_event.store(sound);
    }

    #[must_use]
    pub fn get_sound_event(&self) -> Sound {
        self.sound_event.load()
    }

    #[must_use]
    pub fn get_weapon_item(&self) -> Option<ItemStack> {
        self.weapon.read().ok().and_then(|w| w.clone())
    }

    /// Applies projectile-spawned enchantment effects matching vanilla `Projectile::applyOnProjectileSpawned`.
    pub fn apply_on_projectile_spawned(&self, pickup_item_stack: &ItemStack) {
        let weapon = self.weapon.read().ok().and_then(|w| w.clone());
        super::apply_on_projectile_spawned(
            self.get_entity(),
            pickup_item_stack,
            weapon.as_ref(),
            Some(self),
        );
    }

    #[must_use]
    pub const fn entity_type_for_item(item: &'static Item) -> &'static EntityType {
        if item.id == Item::SPECTRAL_ARROW.id {
            &EntityType::SPECTRAL_ARROW
        } else {
            &EntityType::ARROW
        }
    }

    #[must_use]
    pub const fn default_item(entity_type: &'static EntityType) -> &'static Item {
        if entity_type.id == EntityType::SPECTRAL_ARROW.id {
            &Item::SPECTRAL_ARROW
        } else {
            &Item::ARROW
        }
    }

    fn write_item_stack_nbt(item_stack: &ItemStack, nbt: &mut pumpkin_nbt::compound::NbtCompound) {
        if let Some(item) = item_stack.copy_with_count(1).to_nbt() {
            nbt.put_compound("item", item);
        }
    }

    fn read_item_stack_nbt(nbt: &pumpkin_nbt::compound::NbtCompound) -> Option<ItemStack> {
        nbt.get_compound("item")
            .and_then(ItemStack::read_item_stack)
            .map(|item_stack| item_stack.copy_with_count(1))
    }

    fn pickup_item_stack(item_stack: &ItemStack) -> ItemStack {
        item_stack.copy_with_count(1)
    }

    const fn spectral_glowing_effect(duration: i32) -> pumpkin_data::potion::Effect {
        pumpkin_data::potion::Effect {
            effect_type: &pumpkin_data::effect::StatusEffect::GLOWING,
            duration,
            amplifier: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        }
    }

    fn is_potion_contents_empty_stack(item_stack: &ItemStack) -> bool {
        item_stack
            .get_data_component::<PotionContentsImpl>()
            .is_none_or(|pc| {
                pc.potion_id.is_none()
                    && pc.custom_color.is_none()
                    && pc.custom_effects.is_empty()
                    && pc.custom_name.is_none()
            })
    }

    fn is_potion_contents_empty(&self) -> bool {
        let item_stack = self
            .item_stack
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::is_potion_contents_empty_stack(&item_stack)
    }

    fn update_color(&self) {
        if self.entity.entity_type.id == EntityType::SPECTRAL_ARROW.id {
            return;
        }
        let color = {
            let item_stack = self
                .item_stack
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::get_effect_color(&item_stack)
        };
        self.entity
            .set_synced_data(pumpkin_data::tracked_data::arrow::ID_EFFECT_COLOR, color);
    }

    pub fn set_pickup_item_stack(&self, item_stack: &ItemStack) {
        let updated = if item_stack.is_empty() {
            ItemStack::new(1, Self::default_item(self.entity.entity_type))
        } else {
            item_stack.copy_with_count(1)
        };
        *self
            .item_stack
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = updated;
        self.update_color();
    }

    #[must_use]
    pub fn get_effect_color(item_stack: &ItemStack) -> i32 {
        if Self::is_potion_contents_empty_stack(item_stack) {
            return Self::NO_EFFECT_COLOR;
        }
        if let Some(pc) = item_stack.get_data_component::<PotionContentsImpl>()
            && let Some(color) = pc.custom_color
        {
            return color;
        }
        let effects = crate::item::potion::PotionContents::read_potion_effects(item_stack);
        let mut r = 0;
        let mut g = 0;
        let mut b = 0;
        let mut total = 0;
        for (effect, _, amplifier, _, show_particles, _) in effects {
            if !show_particles {
                continue;
            }
            let color = effect.color;
            let weight = i32::from(amplifier) + 1;
            r += weight * ((color >> 16) & 0xFF);
            g += weight * ((color >> 8) & 0xFF);
            b += weight * (color & 0xFF);
            total += weight;
        }
        if total == 0 {
            Self::BASE_POTION_COLOR
        } else {
            (0xFFi32 << 24) | ((r / total) << 16) | ((g / total) << 8) | (b / total)
        }
    }

    pub fn set_velocity_from_rotation(
        &self,
        pitch: f32,
        yaw: f32,
        roll: f32,
        speed: f32,
        divergence: f32,
    ) {
        let yaw_rad = yaw.to_radians();
        let pitch_rad = pitch.to_radians();
        let roll_rad = (pitch + roll).to_radians();

        let x = -yaw_rad.sin() * pitch_rad.cos();
        let y = -roll_rad.sin();
        let z = yaw_rad.cos() * pitch_rad.cos();

        self.set_velocity(
            f64::from(x),
            f64::from(y),
            f64::from(z),
            f64::from(speed),
            f64::from(divergence),
        );
    }

    pub fn set_velocity(&self, x: f64, y: f64, z: f64, power: f64, uncertainty: f64) {
        fn next_triangular(mode: f64, deviation: f64) -> f64 {
            deviation.mul_add(rand::random::<f64>() - rand::random::<f64>(), mode)
        }

        let velocity = Vector3::new(x, y, z)
            .normalize()
            .add_raw(
                next_triangular(0.0, 0.017_227_5 * uncertainty),
                next_triangular(0.0, 0.017_227_5 * uncertainty),
                next_triangular(0.0, 0.017_227_5 * uncertainty),
            )
            .multiply(power, power, power);

        self.entity.velocity.store(velocity);
        let len = velocity.horizontal_length();
        self.entity.set_rotation(
            velocity.x.atan2(velocity.z) as f32 * 57.295_776,
            velocity.y.atan2(len) as f32 * 57.295_776,
        );
        self.flight.life.store(0, Ordering::Relaxed);
    }

    fn get_flags(&self) -> u8 {
        let mut flags = 0u8;
        if self.is_critical.load(Ordering::Relaxed) {
            flags |= 0x01;
        }
        if self.is_no_physics() {
            flags |= 0x02;
        }
        flags
    }

    pub fn set_critical(&self, critical: bool) {
        self.is_critical.store(critical, Ordering::Relaxed);
        let flags = self.get_flags();
        self.entity
            .set_synced_data(pumpkin_data::tracked_data::abstract_arrow::ID_FLAGS, flags);
    }

    pub fn set_no_physics(&self, no_physics: bool) {
        self.entity.no_physics.store(no_physics, Ordering::Relaxed);
        let flags = self.get_flags();
        self.entity
            .set_synced_data(pumpkin_data::tracked_data::abstract_arrow::ID_FLAGS, flags);
    }

    #[must_use]
    pub fn is_no_physics(&self) -> bool {
        self.entity.no_physics.load(Ordering::Relaxed)
    }

    pub fn set_base_damage_from_mob(&self, power: f64, difficulty_id: i32) {
        fn next_triangular(mode: f64, deviation: f64) -> f64 {
            deviation.mul_add(rand::random::<f64>() - rand::random::<f64>(), mode)
        }
        let diff_factor = f64::from(difficulty_id) * 0.11;
        let base = power * 2.0 + next_triangular(diff_factor, 0.57425);
        self.set_base_damage(base);
    }

    pub fn set_pierce_level(&self, level: u8) {
        self.pierce_level.store(level, Ordering::Relaxed);
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::abstract_arrow::PIERCE_LEVEL,
            level,
        );
    }

    #[must_use]
    pub fn get_base_damage(&self) -> f64 {
        f64::from_bits(self.base_damage.load(Ordering::Relaxed))
    }

    pub fn set_base_damage(&self, damage: f64) {
        self.base_damage.store(damage.to_bits(), Ordering::Relaxed);
    }

    /// Vanilla `Arrow.addEffect`: adds a custom effect to the arrow's potion contents.
    pub fn add_effect(&self, effect: &'static StatusEffect, duration: i32) {
        let mut item_stack = self
            .item_stack
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut contents = item_stack
            .get_data_component::<PotionContentsImpl>()
            .cloned()
            .unwrap_or(PotionContentsImpl {
                potion_id: None,
                custom_color: None,
                custom_effects: Vec::new(),
                custom_name: None,
            });
        contents.custom_effects.push(StatusEffectInstance {
            effect_id: Cow::Borrowed(effect.minecraft_name),
            amplifier: 0,
            duration,
            ambient: false,
            show_particles: true,
            show_icon: true,
        });
        item_stack.set_data_component(contents);
        drop(item_stack);
        self.update_color();
    }

    pub fn set_flame(&self, flame: bool) {
        if flame {
            self.entity.set_on_fire_for(Self::FLAME_SECONDS);
        } else {
            self.entity.extinguish();
        }
    }

    #[must_use]
    pub fn is_on_fire(&self) -> bool {
        self.entity.is_on_fire()
    }
}

impl EntityBase for ArrowEntity {
    fn on_above_bubble_column(&self, drag_down: bool, pos: &BlockPos) {
        if !self.flight.is_in_ground() {
            let entity = self.get_entity();
            bubble_column::push_projectile(entity, drag_down, true);
            bubble_column::send_bubble_column_particles(&entity.world.load(), pos);
        }
    }

    fn on_inside_bubble_column(&self, drag_down: bool) {
        if !self.flight.is_in_ground() {
            bubble_column::push_projectile(self.get_entity(), drag_down, false);
        }
    }

    fn should_bounce_on_world_border(&self) -> bool {
        true
    }

    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.owner)
    }

    fn write_custom_nbt(&self, nbt: &mut pumpkin_nbt::compound::NbtCompound) {
        self.flight.write_nbt(nbt);
        nbt.put_byte("pickup", self.pickup.load().to_byte() as i8);
        nbt.put_double("damage", self.get_base_damage());
        nbt.put_bool("crit", self.is_critical.load(Ordering::Relaxed));
        nbt.put_byte(
            "PierceLevel",
            self.pierce_level.load(Ordering::Relaxed) as i8,
        );
        nbt.put_string(
            "SoundEvent",
            format!("minecraft:{}", self.get_sound_event().to_name()),
        );
        let item_stack = self
            .item_stack
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::write_item_stack_nbt(&item_stack, nbt);
        drop(item_stack);
        if let Some(weapon) = self.get_weapon_item()
            && !weapon.is_empty()
            && let Some(weapon_nbt) = weapon.copy_with_count(1).to_nbt()
        {
            nbt.put_compound("weapon", weapon_nbt);
        }
        if self.entity.entity_type.id == EntityType::SPECTRAL_ARROW.id {
            nbt.put_int("Duration", self.duration.load(Ordering::Relaxed));
        }
    }

    fn read_custom_nbt(&self, nbt: &pumpkin_nbt::compound::NbtCompound) {
        let in_ground = self.flight.read_nbt(nbt);
        self.set_in_ground(in_ground);

        let pickup = nbt
            .get_numeric_byte("pickup")
            .map_or(ArrowPickup::Disallowed, |b| ArrowPickup::from_byte(b as u8));
        self.pickup.store(pickup);

        self.set_base_damage(
            nbt.get_numeric_double("damage")
                .unwrap_or(Self::ARROW_BASE_DAMAGE),
        );
        self.set_critical(nbt.get_bool("crit").unwrap_or(false));
        self.set_pierce_level(nbt.get_numeric_byte("PierceLevel").unwrap_or(0).max(0) as u8);

        let sound_event = nbt
            .get_string("SoundEvent")
            .and_then(|name| Sound::from_name(name.strip_prefix("minecraft:").unwrap_or(name)))
            .unwrap_or(Sound::EntityArrowHit);
        self.set_sound_event(sound_event);

        let item_stack = Self::read_item_stack_nbt(nbt)
            .unwrap_or_else(|| ItemStack::new(1, Self::default_item(self.entity.entity_type)));
        self.set_pickup_item_stack(&item_stack);

        let weapon = nbt
            .get_compound("weapon")
            .and_then(ItemStack::read_item_stack)
            .filter(|stack| !stack.is_empty())
            .map(|stack| stack.copy_with_count(1));
        *self
            .weapon
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = weapon;

        if self.entity.entity_type.id == EntityType::SPECTRAL_ARROW.id {
            let duration = nbt
                .get_numeric_int("Duration")
                .unwrap_or(Self::DEFAULT_SPECTRAL_DURATION);
            self.duration.store(duration, Ordering::Relaxed);
        }
    }

    fn init_data_tracker(&self) {
        let entity = self.get_entity();
        let flags = self.get_flags();
        let pierce = self.pierce_level.load(Ordering::Relaxed);
        let in_ground = self.flight.is_in_ground();

        if entity.entity_type.id == EntityType::SPECTRAL_ARROW.id {
            entity.set_synced_data(pumpkin_data::tracked_data::spectral_arrow::ID_FLAGS, flags);
            entity.set_synced_data(
                pumpkin_data::tracked_data::spectral_arrow::PIERCE_LEVEL,
                pierce,
            );
            entity.set_synced_data(
                pumpkin_data::tracked_data::spectral_arrow::IN_GROUND,
                in_ground,
            );
        } else {
            let item_stack = self
                .item_stack
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let color = Self::get_effect_color(&item_stack);
            entity.set_synced_data(pumpkin_data::tracked_data::arrow::ID_FLAGS, flags);
            entity.set_synced_data(pumpkin_data::tracked_data::arrow::PIERCE_LEVEL, pierce);
            entity.set_synced_data(pumpkin_data::tracked_data::arrow::IN_GROUND, in_ground);
            entity.set_synced_data(pumpkin_data::tracked_data::arrow::ID_EFFECT_COLOR, color);
        }

        if self.is_on_fire() {
            entity.set_on_fire(true);
        }
    }

    fn java_spawn_metadata(&self, version: JavaMinecraftVersion) -> Option<Box<[u8]>> {
        let entity = self.get_entity();
        let flags = self.get_flags();
        let pierce = self.pierce_level.load(Ordering::Relaxed);
        let in_ground = self.flight.is_in_ground();
        let shared_flags = entity.flags.load(Ordering::Relaxed);

        let mut buf = Vec::new();
        if shared_flags != 0 {
            let _ = Metadata::new(
                pumpkin_data::tracked_data::entity::DATA_SHARED_FLAGS_ID,
                shared_flags,
            )
            .write(&mut buf, &version);
        }
        if entity.entity_type.id == EntityType::SPECTRAL_ARROW.id {
            let _ = Metadata::new(pumpkin_data::tracked_data::spectral_arrow::ID_FLAGS, flags)
                .write(&mut buf, &version);
            let _ = Metadata::new(
                pumpkin_data::tracked_data::spectral_arrow::PIERCE_LEVEL,
                pierce,
            )
            .write(&mut buf, &version);
            let _ = Metadata::new(
                pumpkin_data::tracked_data::spectral_arrow::IN_GROUND,
                in_ground,
            )
            .write(&mut buf, &version);
        } else {
            let item_stack = self
                .item_stack
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let color = Self::get_effect_color(&item_stack);
            let _ = Metadata::new(pumpkin_data::tracked_data::arrow::ID_FLAGS, flags)
                .write(&mut buf, &version);
            let _ = Metadata::new(pumpkin_data::tracked_data::arrow::PIERCE_LEVEL, pierce)
                .write(&mut buf, &version);
            let _ = Metadata::new(pumpkin_data::tracked_data::arrow::IN_GROUND, in_ground)
                .write(&mut buf, &version);
            if color != -1 {
                let _ = Metadata::new(pumpkin_data::tracked_data::arrow::ID_EFFECT_COLOR, color)
                    .write(&mut buf, &version);
            }
        }
        (!buf.is_empty()).then(|| {
            buf.put_u8(255);
            buf.into_boxed_slice()
        })
    }

    fn is_pushed_by_fluids(&self) -> bool {
        !self.flight.is_in_ground() && !self.entity.no_physics.load(Ordering::Relaxed)
    }

    fn push(&self, entity: &dyn EntityBase) {
        if !self.flight.is_in_ground() {
            crate::entity::push_entity(self, entity);
        }
    }

    fn move_by(&self, caller: &dyn EntityBase, mover: MoverType, motion: Vector3<f64>) {
        abstract_arrow::move_by(self, caller, mover, motion);
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        abstract_arrow::tick(self, caller, server);
        if self.entity.entity_type.id != EntityType::SPECTRAL_ARROW.id && self.flight.is_in_ground()
        {
            let in_ground_time = self.flight.in_ground_time.load(Ordering::Relaxed);
            if in_ground_time >= Self::EXPOSED_POTION_DECAY_TIME && !self.is_potion_contents_empty()
            {
                // Broadcast the potion puff while `ID_EFFECT_COLOR` still holds the arrow's tint.
                self.entity.world.load().send_to_tracking_players_and_self(
                    &self.entity,
                    &CEntityStatus::new(self.entity.entity_id, Self::EVENT_POTION_PUFF),
                );
                self.set_pickup_item_stack(&ItemStack::new(1, &Item::ARROW));
            }
        }
    }

    fn on_hit(&self, hit: ProjectileHit) {
        let (hit_pos, hit_entity) = match hit {
            ProjectileHit::Block { hit_pos, .. } => (hit_pos, None),
            ProjectileHit::Entity {
                ref entity,
                hit_pos,
                ..
            } => (hit_pos, Some(entity.get_entity().entity_id)),
        };
        let hit_event = crate::plugin::api::events::entity::projectile_hit::ProjectileHitEvent::new(
            self.entity.entity_id,
            hit_pos,
            hit_entity,
        );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, hit_event);
        }

        match hit {
            ProjectileHit::Block {
                pos,
                hit_pos,
                world_border,
                ..
            } => self.on_hit_block(&pos, hit_pos, world_border),
            ProjectileHit::Entity {
                entity: target,
                hit_pos,
                ..
            } => self.on_hit_entity(&target, hit_pos),
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    #[allow(dead_code, clippy::unused_self)]
    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn receives_player_touch(&self) -> bool {
        true
    }

    fn on_player_collision(&self, player: &Arc<Player>) {
        if !(self.flight.is_in_ground() || self.is_no_physics())
            || self.flight.shake_time.load(Ordering::Relaxed) > 0
        {
            return;
        }

        // Check pickup rules
        let pickup = self.pickup.load();
        match pickup {
            ArrowPickup::Disallowed => return,
            ArrowPickup::CreativeOnly if !player.is_creative() => return,
            _ => {}
        }

        if let Some(player_arc) = player.world().get_player_by_uuid(player.gameprofile.id)
            && let Some(server) = player.world().server.upgrade()
        {
            let mut event = crate::plugin::api::events::player::player_pickup_arrow::PlayerPickupArrowEvent::new(
                player_arc,
                self.entity.entity_id,
            );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }

        // Pickup callbacks may teleport or respawn the player.
        if player.living_entity.health.load() <= 0.0
            || player.is_spectator()
            || player.world().uuid != self.entity.world.load().uuid
            || !crate::world::pickup_area(player).intersects(&self.entity.bounding_box.load())
        {
            return;
        }

        let mut stack = Self::pickup_item_stack(
            &self
                .item_stack
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let item_id = i32::from(stack.item.id);
        let picked_up = match pickup {
            ArrowPickup::Disallowed => false,
            ArrowPickup::CreativeOnly => player.is_creative(),
            ArrowPickup::Allowed => {
                player.inventory.insert_stack_anywhere(&mut stack) || player.is_creative()
            }
        };
        if picked_up {
            player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::PickedUp,
                item_id,
                1,
            );
            player.living_entity.pickup(&self.entity, 1);
            player.sync_inventory_to_client();
            self.get_entity().remove();
        }
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl ArrowEntity {
    fn on_hit_block(&self, pos: &BlockPos, hit_pos: Vector3<f64>, world_border: bool) {
        let entity = self.get_entity();
        let world = entity.world.load();
        if !world_border
            && world.get_block(pos) == &pumpkin_data::Block::TARGET
            && let Some(player) = self.owner.get_player(&world)
        {
            player.trigger_advancement(AdvancementTrigger::Bullseye);
        }
        if !world_border && let Some(weapon) = self.get_weapon_item() {
            let owner_player = self.owner.get_player(&world);
            EnchantmentHelper::on_hit_block(
                &world,
                entity,
                owner_player.as_ref(),
                pos,
                hit_pos,
                &weapon,
            );
        }

        abstract_arrow::stick_in_block(self, self.get_sound_event());
        self.set_critical(false);
        self.set_pierce_level(0);
        self.set_sound_event(Sound::EntityArrowHit);
    }

    fn try_record_pierce(&self, pierce: u8, target_id: i32) -> bool {
        if pierce == 0 {
            return true;
        }
        let mut pierced = self
            .flight
            .pierced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pierced.len() > usize::from(pierce) {
            return false;
        }
        pierced.push(target_id);
        true
    }

    fn record_killed_by_arrow(
        &self,
        shooter: Option<Arc<Player>>,
        pierce: u8,
        dead_victim: Option<KilledArrowVictim>,
        weapon: Option<ItemStack>,
    ) {
        let victims = if pierce > 0 {
            let mut killed = self
                .flight
                .pierced_and_killed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(victim) = dead_victim {
                killed.push(victim);
            }
            Some(killed.clone())
        } else {
            dead_victim.map(|victim| vec![victim])
        };
        if let (Some(victims), Some(shooter)) = (victims, shooter) {
            shooter.trigger_advancement(AdvancementTrigger::KilledByArrow {
                origin: shooter.position(),
                victims,
                fired_from_weapon: weapon,
            });
        }
    }

    fn handle_deflected_entity(&self, target: &dyn EntityBase, fire_ticks: i32) {
        let entity = self.get_entity();
        target
            .get_entity()
            .fire_ticks
            .store(fire_ticks, Ordering::Relaxed);
        deflect(
            self,
            ProjectileDeflection::Reverse,
            Some(target),
            self.owner.uuid(),
            false,
            Vector3::new(0.2, 0.2, 0.2),
        );
        if entity.velocity.load().length_squared() < 1.0e-7 {
            if self.pickup.load() == ArrowPickup::Allowed {
                let item_stack = self
                    .item_stack
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                entity.spawn_at_location_with_offset(
                    Self::pickup_item_stack(&item_stack),
                    Vector3::new(0.0, f64::from(0.1f32), 0.0),
                );
            }
            entity.remove();
        }
    }

    fn on_hit_entity(&self, target: &Arc<dyn EntityBase>, hit_pos: Vector3<f64>) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let velocity = entity.velocity.load();
        let pow = f64::from(velocity.length() as f32);
        let mut arrow_damage = self.get_base_damage();
        let weapon = self.get_weapon_item();
        if let Some(weapon) = weapon.as_ref() {
            arrow_damage = EnchantmentHelper::modify_damage(weapon, arrow_damage);
        }
        let mut damage = (pow * arrow_damage).clamp(0.0, f64::from(i32::MAX)).ceil() as i32;

        let pierce = self.pierce_level.load(Ordering::Relaxed);
        let target_entity = target.get_entity();
        if !self.try_record_pierce(pierce, target_entity.entity_id) {
            entity.remove();
            return;
        }

        if self.is_critical.load(Ordering::Relaxed) {
            let bonus = rand::random_range(0..damage / 2 + 2);
            damage = damage.saturating_add(bonus);
        }

        let owner = self.owner.get(&world);
        if let Some(living_owner) = owner.as_deref().and_then(EntityBase::get_living_entity) {
            living_owner.set_last_hurt_mob(target.as_ref());
        }

        let fire_ticks = target_entity.fire_ticks.load(Ordering::Relaxed);
        if self.is_on_fire() {
            target_entity.set_on_fire_for(Self::IGNITE_SECONDS);
        }

        let shooter = self.owner.get_player(&world);
        // Capture equipment/mount/ground state before damage_with_context can drop loot on death.
        let pre_hit_victim = target
            .get_living_entity()
            .filter(|_| shooter.is_some())
            .map(|living| KilledArrowVictim::capture(target.as_ref(), living));

        let hurt = target.damage_with_context(
            target.as_ref(),
            damage as f32,
            DamageType::ARROW,
            Some(hit_pos),
            Some(self),
            // An ownerless arrow is its own cause.
            Some(owner.as_deref().unwrap_or(self)),
        );

        if hurt {
            if let Some(living) = target.get_living_entity() {
                if pierce == 0 {
                    living.set_arrow_count(living.get_arrow_count() + 1);
                }
                self.do_knockback(target.as_ref(), living);
                EnchantmentHelper::on_post_attack_with_item_source(
                    target.as_ref(),
                    weapon.as_ref(),
                    Some(owner.as_deref().unwrap_or(self)),
                    Some(self),
                    DamageType::ARROW,
                );
                self.do_post_hurt_effects(living);
                if let Some(hit_player) = target.get_player()
                    && let Some(shooter) = shooter.as_ref()
                    && !entity.silent.load(Ordering::Relaxed)
                    && hit_player.entity_id() != shooter.entity_id()
                {
                    shooter
                        .try_send_client_packet(&CGameEvent::new(GameEvent::ArrowHitPlayer, 0.0));
                }
                let dead_victim = pre_hit_victim.filter(|_| !living.is_alive());
                self.record_killed_by_arrow(shooter, pierce, dead_victim, weapon);
            }
            self.play_entity_sound(
                self.get_sound_event(),
                1.0,
                abstract_arrow::hit_sound_pitch(),
            );
            if pierce == 0 {
                entity.remove();
            }
        } else if target.projectile_receives_side_effects_on_hit(false) {
            self.handle_deflected_entity(target.as_ref(), fire_ticks);
        }
    }

    /// Effects for a target the arrow hurt: the tipped potion, or glowing from a spectral arrow.
    fn do_post_hurt_effects(&self, living: &LivingEntity) {
        let world = living.entity.world.load();
        let owner = self.owner.get(&world);
        let source: &dyn EntityBase = owner.as_deref().unwrap_or(self);
        if self.entity.entity_type.id == EntityType::SPECTRAL_ARROW.id {
            let duration = self.duration.load(Ordering::Relaxed);
            living.add_effect_with_source(Self::spectral_glowing_effect(duration), Some(source));
            return;
        }
        let item_stack = self
            .item_stack
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let scale = item_stack
            .get_data_component::<PotionDurationScaleImpl>()
            .map_or(1.0, |component| component.scale);
        crate::item::potion::PotionContents::apply_effects_to(
            living,
            crate::item::potion::PotionContents::read_potion_effects(&item_stack),
            scale,
            crate::item::potion::PotionApplicationSource::Arrow,
            None,
            Some(source),
        );
    }

    /// Knockback from the firing weapon (e.g. Punch), reduced by target knockback resistance.
    fn do_knockback(&self, target: &dyn EntityBase, living: &LivingEntity) {
        let knockback = f64::from(self.get_weapon_item().map_or(0.0, |weapon| {
            EnchantmentHelper::modify_knockback(&weapon, 0.0)
        }));
        if knockback <= 0.0 {
            return;
        }
        let resistance = (1.0
            - living
                .get_attribute_value(&pumpkin_data::attributes::Attributes::KNOCKBACK_RESISTANCE))
        .max(0.0);
        let velocity = self.entity.velocity.load();
        let push =
            Vector3::new(velocity.x, 0.0, velocity.z).normalize() * (knockback * 0.6 * resistance);
        if push.length_squared() > 0.0
            && target.apply_push_impulse(Vector3::new(push.x, 0.1, push.z))
        {
            living.entity.velocity_dirty.store(true, Ordering::Relaxed);
        }
    }
}

impl AbstractArrow for ArrowEntity {
    fn flight(&self) -> &ArrowFlight {
        &self.flight
    }

    fn owner(&self) -> &ProjectileOwner {
        &self.owner
    }

    fn water_inertia(&self) -> f64 {
        Self::WATER_INERTIA
    }

    fn pierce_level(&self) -> u8 {
        self.pierce_level.load(Ordering::Relaxed)
    }

    fn set_in_ground(&self, in_ground: bool) {
        self.flight.in_ground.store(in_ground, Ordering::Relaxed);
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::abstract_arrow::IN_GROUND,
            in_ground,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::ArrowEntity;
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{
        DataComponentImpl, PotionContentsImpl, PotionDurationScaleImpl,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;

    fn tipped_payload(count: u8) -> ItemStack {
        let mut tipped = ItemStack::new(32, &Item::TIPPED_ARROW);
        tipped.patch.push((
            DataComponent::PotionContents,
            Some(
                PotionContentsImpl {
                    potion_id: Some(5),
                    custom_color: Some(0x123456),
                    custom_effects: Vec::new(),
                    custom_name: Some("payload".to_string()),
                }
                .to_dyn(),
            ),
        ));
        tipped.patch.push((
            DataComponent::PotionDurationScale,
            Some(PotionDurationScaleImpl { scale: 0.5 }.to_dyn()),
        ));
        tipped.copy_with_count(count)
    }

    #[test]
    fn projectile_payload_keeps_components_at_one_count() {
        let tipped = tipped_payload(32);

        let payload = tipped.copy_with_count(1);

        assert_eq!(payload.item_count, 1);
        assert!(payload.are_items_and_components_equal(&tipped));
        assert_eq!(
            ArrowEntity::entity_type_for_item(payload.item),
            &EntityType::ARROW
        );
        assert_eq!(
            ArrowEntity::entity_type_for_item(&Item::SPECTRAL_ARROW),
            &EntityType::SPECTRAL_ARROW
        );
    }

    #[test]
    fn arrow_nbt_payload_round_trips() {
        let payload = tipped_payload(1);
        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();

        ArrowEntity::write_item_stack_nbt(&payload, &mut nbt);
        let restored = ArrowEntity::read_item_stack_nbt(&nbt).expect("arrow payload should decode");

        assert!(restored.are_equal(&payload));
        assert_eq!(restored.item_count, 1);
    }

    #[test]
    fn grounded_pickup_stack_keeps_exact_arrow_payload() {
        let payload = tipped_payload(32);
        let pickup = ArrowEntity::pickup_item_stack(&payload);

        assert_eq!(pickup.item_count, 1);
        assert!(pickup.are_items_and_components_equal(&payload));
    }

    #[test]
    fn spectral_arrow_applies_vanilla_glowing_effect() {
        let effect = ArrowEntity::spectral_glowing_effect(ArrowEntity::DEFAULT_SPECTRAL_DURATION);

        assert_eq!(
            effect.effect_type,
            &pumpkin_data::effect::StatusEffect::GLOWING
        );
        assert_eq!(effect.duration, 200);
        assert_eq!(effect.amplifier, 0);
        assert!(effect.show_particles);
        assert!(effect.show_icon);
    }

    #[test]
    fn tipped_arrow_effect_color_uses_custom_color_or_effects() {
        let tipped = tipped_payload(1);
        let color = ArrowEntity::get_effect_color(&tipped);
        assert_eq!(color, 0x123456);

        let normal = ItemStack::new(1, &Item::ARROW);
        let normal_color = ArrowEntity::get_effect_color(&normal);
        assert_eq!(normal_color, -1);
    }

    #[test]
    fn power_enchantment_damage_formula_matches_vanilla() {
        let base_damage = 2.0;
        let power_1 = base_damage + 1.0 * 0.5 + 0.5;
        let power_5 = base_damage + 5.0 * 0.5 + 0.5;
        assert_eq!(power_1, 3.0);
        assert_eq!(power_5, 5.0);
    }

    #[test]
    fn effect_color_includes_alpha_and_handles_empty_or_hidden_effects() {
        use pumpkin_data::data_component_impl::StatusEffectInstance;
        use pumpkin_data::effect::StatusEffect;
        use std::borrow::Cow;

        let mut visible = ItemStack::new(1, &Item::TIPPED_ARROW);
        visible.set_data_component(PotionContentsImpl {
            potion_id: None,
            custom_color: None,
            custom_effects: vec![StatusEffectInstance {
                effect_id: Cow::Borrowed(StatusEffect::SPEED.minecraft_name),
                amplifier: 0,
                duration: 200,
                ambient: false,
                show_particles: true,
                show_icon: true,
            }],
            custom_name: None,
        });
        assert_eq!(
            ArrowEntity::get_effect_color(&visible),
            (0xFFi32 << 24) | StatusEffect::SPEED.color
        );

        let mut hidden = ItemStack::new(1, &Item::TIPPED_ARROW);
        hidden.set_data_component(PotionContentsImpl {
            potion_id: None,
            custom_color: None,
            custom_effects: vec![StatusEffectInstance {
                effect_id: Cow::Borrowed(StatusEffect::SPEED.minecraft_name),
                amplifier: 0,
                duration: 200,
                ambient: false,
                show_particles: false,
                show_icon: true,
            }],
            custom_name: None,
        });
        assert_eq!(
            ArrowEntity::get_effect_color(&hidden),
            ArrowEntity::BASE_POTION_COLOR
        );

        let mut empty_component = ItemStack::new(1, &Item::TIPPED_ARROW);
        empty_component.set_data_component(PotionContentsImpl {
            potion_id: None,
            custom_color: None,
            custom_effects: Vec::new(),
            custom_name: None,
        });
        assert_eq!(
            ArrowEntity::get_effect_color(&empty_component),
            ArrowEntity::NO_EFFECT_COLOR
        );
    }

    #[test]
    fn intangible_component_forces_creative_only_and_is_stripped() {
        use super::ArrowPickup;
        use pumpkin_data::data_component_impl::IntangibleProjectileImpl;

        let mut stack = ItemStack::new(1, &Item::ARROW);
        stack.set_data_component(IntangibleProjectileImpl);
        let mut pickup = ArrowPickup::Allowed;

        let sanitized = ArrowEntity::sanitize_pickup_stack(&EntityType::ARROW, &stack, &mut pickup);
        assert_eq!(pickup, ArrowPickup::CreativeOnly);
        assert!(
            sanitized
                .get_data_component::<IntangibleProjectileImpl>()
                .is_none()
        );
    }

    #[tokio::test]
    async fn creative_pickup_with_full_inventory_respects_spawner_owner()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{AbstractArrow, ArrowPickup, Entity, EntityBase};
        use crate::entity::ai::test_support;
        use pumpkin_data::data_component_impl::IntangibleProjectileImpl;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_inventory::player::player_inventory::PlayerInventory;
        use pumpkin_util::GameMode;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Archer")?;
        for slot in 0..PlayerInventory::MAIN_SIZE {
            player
                .inventory
                .set_slot(slot, ItemStack::new(64, &Item::DIRT));
        }
        let entity = |ty| Entity::new(world.clone(), player.position(), ty);
        let mut stack = ItemStack::new(1, &Item::ARROW);
        let arrow = ArrowEntity::new_with_item(
            entity(&EntityType::ARROW),
            None,
            &stack,
            ArrowPickup::Allowed,
        );
        arrow.set_in_ground(true);
        arrow.on_player_collision(&player);
        assert!(!arrow.entity.is_removed());
        player.gamemode.store(GameMode::Creative);
        arrow.on_player_collision(&player);
        assert!(arrow.entity.is_removed());

        let spawner = entity(&EntityType::OMINOUS_ITEM_SPAWNER);
        stack.set_data_component(IntangibleProjectileImpl);
        let spawned = ArrowEntity::new_with_item(
            entity(&EntityType::ARROW),
            Some(&spawner),
            &stack,
            ArrowPickup::Disallowed,
        );
        spawned.set_in_ground(true);
        spawned.on_player_collision(&player);
        assert!(!spawned.entity.is_removed());

        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn arrow_and_spectral_nbt_round_trip_and_absent_reset()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{ArrowPickup, Entity, EntityBase, Ordering};
        use crate::entity::ai::test_support::world;
        use pumpkin_data::sound::Sound;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);

        let arrow = ArrowEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 65.0, 0.5),
                &EntityType::ARROW,
            ),
            None,
        );
        arrow.pickup.store(ArrowPickup::Allowed);
        arrow.set_base_damage(4.5);
        arrow.set_critical(true);
        arrow.set_pierce_level(2);
        arrow.set_sound_event(Sound::ItemCrossbowHit);
        arrow.flight.life.store(120, Ordering::Relaxed);
        *arrow.weapon.write().expect("weapon lock") = Some(ItemStack::new(1, &Item::CROSSBOW));

        let mut nbt = NbtCompound::new();
        arrow.write_custom_nbt(&mut nbt);
        assert!(!nbt.has("Duration"));
        assert_eq!(
            nbt.get_string("SoundEvent"),
            Some("minecraft:item.crossbow.hit")
        );
        assert!(nbt.has("weapon"));

        let restored = ArrowEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 65.0, 0.5),
                &EntityType::ARROW,
            ),
            None,
        );
        restored.read_custom_nbt(&nbt);
        assert_eq!(restored.pickup.load(), ArrowPickup::Allowed);
        assert!((restored.get_base_damage() - 4.5).abs() < 1.0e-9);
        assert!(restored.is_critical.load(Ordering::Relaxed));
        assert_eq!(restored.pierce_level.load(Ordering::Relaxed), 2);
        assert_eq!(restored.get_sound_event(), Sound::ItemCrossbowHit);
        assert_eq!(restored.flight.life.load(Ordering::Relaxed), 120);
        assert_eq!(
            restored.get_weapon_item().map(|w| w.item),
            Some(&Item::CROSSBOW)
        );

        restored.read_custom_nbt(&NbtCompound::new());
        assert_eq!(restored.pickup.load(), ArrowPickup::Disallowed);
        assert!((restored.get_base_damage() - ArrowEntity::ARROW_BASE_DAMAGE).abs() < 1.0e-9);
        assert!(!restored.is_critical.load(Ordering::Relaxed));
        assert_eq!(restored.pierce_level.load(Ordering::Relaxed), 0);
        assert_eq!(restored.get_sound_event(), Sound::EntityArrowHit);
        assert_eq!(restored.flight.life.load(Ordering::Relaxed), 0);
        assert!(restored.get_weapon_item().is_none());

        let spectral = ArrowEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 65.0, 0.5),
                &EntityType::SPECTRAL_ARROW,
            ),
            None,
        );
        spectral.duration.store(340, Ordering::Relaxed);
        let mut spectral_nbt = NbtCompound::new();
        spectral.write_custom_nbt(&mut spectral_nbt);
        assert_eq!(spectral_nbt.get_int("Duration"), Some(340));

        let restored_spectral = ArrowEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 65.0, 0.5),
                &EntityType::SPECTRAL_ARROW,
            ),
            None,
        );
        restored_spectral.read_custom_nbt(&spectral_nbt);
        assert_eq!(restored_spectral.duration.load(Ordering::Relaxed), 340);
        restored_spectral.read_custom_nbt(&NbtCompound::new());
        assert_eq!(
            restored_spectral.duration.load(Ordering::Relaxed),
            ArrowEntity::DEFAULT_SPECTRAL_DURATION
        );

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn weapon_enchantments_apply_on_hit() -> Result<(), Box<dyn std::error::Error>> {
        use super::{ArrowPickup, Entity, EntityBase, Ordering, ProjectileHit};
        use crate::entity::ai::test_support::server;
        use crate::entity::mob::Mob;
        use crate::entity::passive::cow::CowEntity;
        use pumpkin_data::Enchantment;
        use pumpkin_data::data_component_impl::EnchantmentsImpl;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::chunk::ChunkData;
        use std::borrow::Cow;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let shooter = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        let mut bow = ItemStack::new(1, &Item::BOW);
        bow.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![
                (&Enchantment::POWER, 2),
                (&Enchantment::PUNCH, 1),
                (&Enchantment::PIERCING, 1),
            ]),
        });
        let arrow = ArrowEntity::new_shot_with_weapon(
            Entity::new(
                world.clone(),
                Vector3::new(1.5, 64.5, 0.5),
                &EntityType::ARROW,
            ),
            shooter.get_entity(),
            &ItemStack::new(1, &Item::ARROW),
            &bow,
            ArrowPickup::Allowed,
        );
        assert!((arrow.get_base_damage() - ArrowEntity::ARROW_BASE_DAMAGE).abs() < 1.0e-9);
        assert_eq!(arrow.pierce_level.load(Ordering::Relaxed), 1);
        arrow.entity.velocity.store(Vector3::new(1.0, 0.0, 0.0));

        let plain_arrow = ArrowEntity::new_shot_with_weapon(
            Entity::new(
                world.clone(),
                Vector3::new(1.5, 64.5, 0.5),
                &EntityType::ARROW,
            ),
            shooter.get_entity(),
            &ItemStack::new(1, &Item::ARROW),
            &ItemStack::new(1, &Item::BOW),
            ArrowPickup::Allowed,
        );
        plain_arrow
            .entity
            .velocity
            .store(Vector3::new(1.0, 0.0, 0.0));
        let plain_victim = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(2.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        world.add_entity_silent(plain_victim.clone());
        plain_arrow.on_hit(ProjectileHit::Entity {
            entity: plain_victim.clone(),
            hit_pos: plain_victim.get_entity().pos.load(),
            normal: Vector3::new(-1.0, 0.0, 0.0),
        });
        let plain_vx = plain_victim.get_entity().velocity.load().x;

        let victim = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(2.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        world.add_entity_silent(victim.clone());
        let before_health = victim.get_mob_entity().living_entity.health.load();
        arrow.on_hit(ProjectileHit::Entity {
            entity: victim.clone(),
            hit_pos: victim.get_entity().pos.load(),
            normal: Vector3::new(-1.0, 0.0, 0.0),
        });
        // Base damage 2.0 + Power II (2 * 0.5 + 0.5) = 3.5 -> ceil = 4 damage.
        assert_eq!(
            victim.get_mob_entity().living_entity.health.load(),
            before_health - 4.0
        );
        assert!(victim.get_entity().velocity.load().x > plain_vx);

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spectral_arrow_uses_duration_and_ignores_potion_contents()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{ArrowPickup, Entity, EntityBase, Ordering, ProjectileHit};
        use crate::entity::ai::test_support::server;
        use crate::entity::mob::Mob;
        use crate::entity::passive::cow::CowEntity;
        use pumpkin_data::data_component_impl::StatusEffectInstance;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_data::effect::StatusEffect;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::chunk::ChunkData;
        use std::borrow::Cow;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let mut spectral_stack = ItemStack::new(1, &Item::SPECTRAL_ARROW);
        spectral_stack.set_data_component(PotionContentsImpl {
            potion_id: None,
            custom_color: None,
            custom_effects: vec![StatusEffectInstance {
                effect_id: Cow::Borrowed(StatusEffect::SPEED.minecraft_name),
                amplifier: 0,
                duration: 200,
                ambient: false,
                show_particles: true,
                show_icon: true,
            }],
            custom_name: None,
        });
        let spectral = ArrowEntity::new_with_item(
            Entity::new(
                world.clone(),
                Vector3::new(1.5, 64.5, 2.5),
                &EntityType::SPECTRAL_ARROW,
            ),
            None,
            &spectral_stack,
            ArrowPickup::Disallowed,
        );
        spectral.duration.store(80, Ordering::Relaxed);
        spectral.entity.velocity.store(Vector3::new(1.0, 0.0, 0.0));

        let spectral_victim = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(2.5, 64.0, 2.5),
            &EntityType::COW,
        ));
        world.add_entity_silent(spectral_victim.clone());
        spectral.on_hit(ProjectileHit::Entity {
            entity: spectral_victim.clone(),
            hit_pos: spectral_victim.get_entity().pos.load(),
            normal: Vector3::new(-1.0, 0.0, 0.0),
        });
        let living = &spectral_victim.get_mob_entity().living_entity;
        assert_eq!(
            living
                .get_effect(&StatusEffect::GLOWING)
                .map(|effect| effect.duration),
            Some(80)
        );
        assert!(!living.has_effect(&StatusEffect::SPEED));

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn piston_move_dislodges_in_ground_arrow() -> Result<(), Box<dyn std::error::Error>> {
        use super::{AbstractArrow, Entity, EntityBase, Ordering};
        use crate::entity::MoverType;
        use crate::entity::ai::test_support::world;
        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::chunk::ChunkData;
        use pumpkin_world::world::BlockFlags;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let support = BlockPos::new(4, 63, 4);
        world.set_block_state(
            &support,
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );

        let start = Vector3::new(4.5, 64.02, 4.5);
        let arrow = ArrowEntity::new(Entity::new(world.clone(), start, &EntityType::ARROW), None);
        arrow.set_in_ground(true);
        arrow.flight.life.store(50, Ordering::Relaxed);
        arrow.flight.in_ground_time.store(599, Ordering::Relaxed);

        arrow.move_by(&arrow, MoverType::SelfMove, Vector3::new(0.0, 0.2, 0.0));
        assert!(arrow.flight.is_in_ground());

        arrow.entity.set_pos(start);
        arrow.move_by(&arrow, MoverType::Piston, Vector3::new(0.0, 0.2, 0.0));
        assert!(!arrow.flight.is_in_ground());
        assert_eq!(arrow.flight.life.load(Ordering::Relaxed), 0);
        assert_eq!(arrow.flight.in_ground_time.load(Ordering::Relaxed), 599);

        world.level.shutdown().await;
        Ok(())
    }
}
