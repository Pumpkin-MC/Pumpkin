use crossbeam::atomic::AtomicCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

use crate::entity::{Entity, EntityBase, RemovalReason, living::LivingEntity};
use crate::world::{Explosion, ExplosionInteraction, dragon_fight::DragonFight};
use crate::{
    block::blocks::fire::{FireBlockBase, fire::FireBlock},
    entity::{
        ai::brain::memory::codec::{block_pos_from_tag, block_pos_to_tag},
        boss::ender_dragon::EnderDragonEntity,
    },
    server::Server,
};
use pumpkin_data::{
    damage::DamageType,
    tag::{self, Taggable},
};
use pumpkin_data::{entity::EntityType, item::Item, item_stack::ItemStack};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;

pub struct EndCrystalEntity {
    entity: Entity,
    beam_target: Mutex<Option<BlockPos>>,
    show_bottom: AtomicBool,
    pub(crate) summoning_crystal: AtomicCell<Option<Uuid>>,
}

impl EndCrystalEntity {
    #[must_use]
    pub const fn new(mut entity: Entity) -> Self {
        entity.blocks_building = true;
        Self {
            entity,
            beam_target: Mutex::new(None),
            show_bottom: AtomicBool::new(true),
            summoning_crystal: AtomicCell::new(None),
        }
    }

    pub fn set_show_bottom(&self, show_bottom: bool) {
        self.show_bottom.store(show_bottom, Ordering::Relaxed);
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::end_crystal::SHOW_BOTTOM,
            show_bottom,
        );
    }

    pub fn show_bottom(&self) -> bool {
        self.show_bottom.load(Ordering::Relaxed)
    }

    pub fn set_beam_target(&self, beam_target: Option<BlockPos>) {
        *self
            .beam_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = beam_target;
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::end_crystal::BEAM_TARGET,
            beam_target,
        );
    }

    pub fn beam_target(&self) -> Option<BlockPos> {
        *self
            .beam_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn on_destroyed(&self, cause: Option<&dyn EntityBase>) {
        let world = self.entity.world.load();
        let Some(fight) = &world.dragon_fight else {
            return;
        };
        let uuid = DragonFight::on_crystal_destroyed(fight, &world, self.entity.entity_uuid);
        if let Some(dragon) = uuid.and_then(|id| world.get_entity_by_uuid(id))
            && let Some(dragon) = dragon.cast_any().downcast_ref::<EnderDragonEntity>()
        {
            dragon.on_crystal_destroyed(self, cause);
        }
    }
}
impl EntityBase for EndCrystalEntity {
    fn tick(&self, caller: &dyn EntityBase, _server: &Server) {
        self.entity.apply_effects_from_blocks(caller);
        self.entity.tick_portal(caller);
        let world = self.entity.world.load();
        let pos = self.entity.block_pos.load();
        if world.dragon_fight.is_some() && world.get_block_state(&pos).is_air() {
            let block = FireBlockBase::get_fire_type(&world, &pos);
            let fire = FireBlock.get_state_for_position(&world, &block, &pos);
            world.set_block_state(&pos, fire, BlockFlags::NOTIFY_ALL);
        }
    }
    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(id) = self.summoning_crystal.load() {
            nbt.put_uuid("PumpkinSummoningCrystal", id);
        }
        if let Some(pos) = self.beam_target() {
            nbt.put("beam_target", block_pos_to_tag(pos));
        }
        nbt.put_bool("ShowBottom", self.show_bottom());
    }
    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.summoning_crystal
            .store(nbt.get_uuid("PumpkinSummoningCrystal"));
        self.set_beam_target(nbt.get("beam_target").and_then(block_pos_from_tag));
        self.set_show_bottom(nbt.get_numeric_byte("ShowBottom").unwrap_or(1) != 0);
    }
    fn kill(&self, _caller: &dyn EntityBase) {
        let world = self.entity.world.load();
        let _update = DragonFight::removing_crystal(&world, self.entity.entity_uuid);
        self.on_destroyed(None);
        self.entity.kill_and_emit_event(self);
    }
    fn get_pick_result(&self) -> Option<ItemStack> {
        Some(ItemStack::new(1, &Item::END_CRYSTAL))
    }

    fn can_hit(&self) -> bool {
        true
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        _amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.entity.is_invulnerable_to(&damage_type, cause)
            || cause.is_some_and(|e| e.get_entity().entity_type == &EntityType::ENDER_DRAGON)
        {
            return false;
        }

        let world = self.entity.world.load();
        let _update = DragonFight::removing_crystal(&world, self.entity.entity_uuid);
        if !world.remove_entity_with_reason(self, RemovalReason::Killed) {
            return true;
        }
        if !damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_EXPLOSION) {
            let pos = self.entity.pos.load();
            let cause =
                cause.and_then(|cause| world.get_entity_by_id(cause.get_entity().entity_id));
            let explosion = Explosion::new(
                6.0,
                pos,
                world.get_block_interaction(ExplosionInteraction::Block),
            )
            .with_source(self);
            // Without an attacker nobody gets the credit.
            world.run_explosion(&explosion.with_indirect_source(cause));
        }

        self.on_destroyed(cause);
        true
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}
