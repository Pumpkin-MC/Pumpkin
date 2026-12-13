use crate::plugin::api::events::entity::{EffectCause, EffectMobCause};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::EnvironmentAttribute;
use pumpkin_data::tracked_data::TrackedData;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::Difficulty;

use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::mob::conversion::{self, ConversionParams};
use crate::entity::mob::{Mob, MobEntity};
use crate::world::World;
use pumpkin_data::potion::Effect;

pub const CONVERSION_TIME: i32 = 300;
pub const NAUSEA_DURATION_TICKS: i32 = 200;

/// Shared zombification and navigation state for piglins (vanilla `AbstractPiglin`).
#[derive(Default)]
pub struct AbstractPiglinData {
    pub immune_to_zombification: AtomicBool,
    pub time_in_overworld: AtomicI32,
}

impl AbstractPiglinData {
    #[must_use]
    pub fn is_immune_to_zombification(&self) -> bool {
        self.immune_to_zombification.load(Ordering::Relaxed)
    }

    pub fn set_immune_to_zombification(
        &self,
        mob_entity: &MobEntity,
        tracked: TrackedData,
        immune: bool,
    ) {
        self.immune_to_zombification
            .store(immune, Ordering::Relaxed);
        mob_entity
            .living_entity
            .entity
            .set_synced_data(tracked, immune);
    }

    #[must_use]
    pub fn time_in_overworld(&self) -> i32 {
        self.time_in_overworld.load(Ordering::Relaxed)
    }

    pub fn set_time_in_overworld(&self, time: i32) {
        self.time_in_overworld.store(time, Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_converting(&self, mob_entity: &MobEntity, world: &World) -> bool {
        !self.is_immune_to_zombification()
            && !mob_entity.is_no_ai()
            && world.environment_attributes().get_value_bool(
                EnvironmentAttribute::GameplayPiglinsZombify,
                &mob_entity.living_entity.entity.block_pos.load(),
            )
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("IsImmuneToZombification", self.is_immune_to_zombification());
        nbt.put_int("TimeInOverworld", self.time_in_overworld());
    }

    pub fn read_nbt(&self, mob_entity: &MobEntity, tracked: TrackedData, nbt: &NbtCompound) {
        mob_entity.set_can_pick_up_loot(nbt.get_bool("CanPickUpLoot").unwrap_or(true));
        self.set_immune_to_zombification(
            mob_entity,
            tracked,
            nbt.get_bool("IsImmuneToZombification").unwrap_or(false),
        );
        self.set_time_in_overworld(nbt.get_int("TimeInOverworld").unwrap_or(0));
    }
}

pub fn init_abstract_piglin(mob_entity: &MobEntity) {
    mob_entity.set_can_pick_up_loot(true);
    let mut navigator = mob_entity
        .navigator
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    navigator.set_can_open_doors(true);
    navigator.set_pathfinding_malus(PathType::DangerFire, 16.0);
    navigator.set_pathfinding_malus(PathType::DamageFire, -1.0);
}

pub fn tick_overworld_conversion(
    mob: &dyn Mob,
    data: &AbstractPiglinData,
    play_converted_sound: impl FnOnce(),
    finish_conversion: impl FnOnce(),
) {
    let mob_entity = mob.get_mob_entity();
    if !mob_entity.living_entity.is_alive() {
        return;
    }
    let world = mob_entity.living_entity.entity.world.load();
    if data.is_converting(mob_entity, &world) {
        let time = data.time_in_overworld().saturating_add(1);
        data.set_time_in_overworld(time);
        if time > CONVERSION_TIME {
            if world.level_info.load().difficulty != Difficulty::Peaceful {
                play_converted_sound();
            }
            finish_conversion();
        }
    } else {
        data.set_time_in_overworld(0);
    }
}

pub fn finish_zombification(mob: &dyn Mob) {
    conversion::convert_to(
        mob,
        &EntityType::ZOMBIFIED_PIGLIN,
        ConversionParams::single(true, true),
        |zombified| {
            zombified.get_mob_entity().living_entity.add_effect(
                Effect {
                    effect_type: &StatusEffect::NAUSEA,
                    duration: NAUSEA_DURATION_TICKS,
                    amplifier: 0,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                },
                EffectCause::Mob(EffectMobCause::Conversion),
            );
        },
    );
}
