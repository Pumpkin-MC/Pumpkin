use super::BlockEntity;
use crate::block::blocks::beehive::BeehiveBlock;
use crate::block::blocks::campfire::CampfireBlock;
use crate::entity::ageable::AgeableMob;
use crate::entity::mob::Mob;
use crate::entity::passive::bee::BeeEntity;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::world::World;
use crate::world::game_event::GameEventContext;
use pumpkin_data::block_properties::BeeNestLikeProperties;
use pumpkin_data::data_component_impl::BeesImpl;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockStateId, Enchantment};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::RandomImpl;
use pumpkin_world::world::BlockFlags;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};

pub const MAX_OCCUPANTS: usize = 3;
const MIN_TICKS_BEFORE_REENTERING_HIVE: i32 = 400;
const MAX_HONEY_LEVEL: u8 = 5;
const IGNORED_BEE_TAGS: &[&str] = &[
    "Air",
    "drop_chances",
    "equipment",
    "Brain",
    "CanPickUpLoot",
    "DeathTime",
    "fall_distance",
    "FallFlying",
    "Fire",
    "HurtTime",
    "LeftHanded",
    "Motion",
    "NoGravity",
    "OnGround",
    "PortalCooldown",
    "Pos",
    "Rotation",
    "sleeping_pos",
    "CannotEnterHiveTicks",
    "TicksSincePollination",
    "CropsGrownSincePollination",
    "hive_pos",
    "Passengers",
    "leash",
    "UUID",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BeeReleaseStatus {
    HoneyDelivered,
    BeeReleased,
    Emergency,
}

pub struct BeehiveBlockEntity {
    pub position: BlockPos,
    pub bees: Mutex<Vec<NbtTag>>,
    pub flower_pos: Mutex<Option<BlockPos>>,
    reservation: AtomicUsize,
    dirty: AtomicBool,
}

// The low bit belongs to a single operation. Each concurrent unload holds
// a separate reference until its snapshot and detachment are complete.
const ACTIVE: usize = 1;
const UNLOADING: usize = 2;

pub(crate) struct HiveReservation<'a>(Option<(&'a BeehiveBlockEntity, usize)>);

impl<'a> HiveReservation<'a> {
    /// Keep occupants stable during admission, release or removal without
    /// holding the hive mutex across world writes or plugin callbacks.
    pub(crate) fn reserve(owner: Option<&'a dyn BlockEntity>) -> Option<Self> {
        let hive = owner.and_then(|entity| entity.as_any().downcast_ref::<BeehiveBlockEntity>());
        if let Some(hive) = hive {
            let _bees = hive
                .bees
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hive.reservation
                .compare_exchange(0, ACTIVE, Relaxed, Relaxed)
                .ok()?;
        }
        Some(Self(hive.map(|hive| (hive, ACTIVE))))
    }

    pub(crate) fn freeze_for_unload(owner: &'a dyn BlockEntity) -> Option<Self> {
        let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>()?;
        let _bees = hive
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        hive.reservation.fetch_add(UNLOADING, Relaxed);
        Some(Self(Some((hive, UNLOADING))))
    }
}

impl Drop for HiveReservation<'_> {
    fn drop(&mut self) {
        if let Some((hive, amount)) = self.0 {
            hive.reservation.fetch_sub(amount, Relaxed);
        }
    }
}

impl BlockEntity for BeehiveBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let bees = nbt
            .get_list("bees")
            .or_else(|| nbt.get_list("Bees"))
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        let flower_pos = nbt
            .get_int_array("flower_pos")
            .and_then(|arr| (arr.len() == 3).then(|| BlockPos::new(arr[0], arr[1], arr[2])))
            .or_else(|| {
                nbt.get_compound("flower_pos")
                    .or_else(|| nbt.get_compound("FlowerPos"))
                    .map(|c| {
                        BlockPos::new(
                            c.get_int("X").or_else(|| c.get_int("x")).unwrap_or(0),
                            c.get_int("Y").or_else(|| c.get_int("y")).unwrap_or(0),
                            c.get_int("Z").or_else(|| c.get_int("z")).unwrap_or(0),
                        )
                    })
            });
        Self {
            position,
            bees: Mutex::new(bees),
            flower_pos: Mutex::new(flower_pos),
            reservation: AtomicUsize::new(0),
            dirty: AtomicBool::new(false),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let bees = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        nbt.put_list("bees", bees);
        if let Some(fp) = *self
            .flower_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            nbt.put("flower_pos", NbtTag::IntArray(vec![fp.0.x, fp.0.y, fp.0.z]));
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn update_packet_nbt(&self) -> Option<NbtCompound> {
        None
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Relaxed);
    }

    fn has_unsaved_changes(&self, saved: &NbtCompound) -> bool {
        if self.is_dirty() {
            return true;
        }
        let live_bees = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        saved
            .get_list("bees")
            .is_none_or(|saved_bees| saved_bees != live_bees.as_slice())
    }

    fn tick(&self, world: &Arc<World>) {
        if self.is_empty() {
            return;
        }
        let state = world.get_block_state_id(&self.position);
        if !Block::from_state_id(state).has_built_in_tag(&tag::Block::MINECRAFT_BEEHIVES) {
            return;
        }
        self.tick_occupants(world, state);
        if !self.is_empty() {
            let roll = world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next_f64();
            if roll < 0.005 {
                let mut pos = self.position.to_centered_f64();
                pos.y -= 0.5;
                world.play_sound(Sound::BlockBeehiveWork, SoundCategory::Blocks, &pos);
            }
        }
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        let bees = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        stack.set_data_component(BeesImpl { bees });
    }

    fn collect_loot_components(&self, stack: &mut ItemStack, tool: Option<&ItemStack>) {
        if tool
            .is_some_and(|t| !t.is_empty() && t.get_enchantment_level(&Enchantment::SILK_TOUCH) > 0)
        {
            self.collect_item_components(stack);
        }
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        nbt.child_tags.remove("bees");
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        let mut stored = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.reservation.load(Relaxed) != 0 {
            return;
        }
        stored.clear();
        if let Some(bees) = stack.get_data_component::<BeesImpl>() {
            stored.extend(bees.bees.iter().cloned());
        }
    }

    fn set_changed(&self, world: &Arc<World>) {
        if !self.is_empty() && self.is_fire_nearby(world) {
            self.empty_all_living_from_hive(world, world.get_block_state_id(&self.position), None);
        }
        self.dirty.store(true, Relaxed);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn on_player_destroyed(
        &self,
        world: &Arc<World>,
        state: BlockStateId,
        player: &Arc<Player>,
        tool: &ItemStack,
    ) {
        if BeehiveBlock::releases_bees_when_mined(Block::from_state_id(state), tool) {
            world.update_neighbour_for_output_signal(&self.position, Block::from_state_id(state));
            BeehiveBlock::anger_nearby_bees(world, &self.position);
        }
        player.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::BeeNestDestroyed {
                block_id: format!("minecraft:{}", Block::from_state_id(state).name),
                tool: tool.clone(),
                num_bees_inside: self.occupant_count() as i32,
            },
        );
    }
}

impl BeehiveBlockEntity {
    pub const ID: &'static str = "minecraft:beehive";

    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            bees: Mutex::new(Vec::new()),
            flower_pos: Mutex::new(None),
            reservation: AtomicUsize::new(0),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn occupant_count(&self) -> usize {
        self.bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn is_full(&self) -> bool {
        self.occupant_count() == MAX_OCCUPANTS
    }

    pub fn is_empty(&self) -> bool {
        self.occupant_count() == 0
    }

    pub fn is_fire_nearby(&self, world: &World) -> bool {
        BlockPos::iterate_outwards(self.position, 1, 1, 1)
            .any(|pos| world.get_block(&pos) == &Block::FIRE)
    }

    // Pin the owner before locking the occupants. Never call back into the world
    // while holding the live map entry.
    fn with_live_owner<T>(&self, world: &World, action: impl FnOnce() -> Option<T>) -> Option<T> {
        let key = self.position.chunk_position();
        let _loaded = world.level.loaded_chunks.get(&key)?;
        let live = world.block_entities.get(&key)?;
        if !std::ptr::addr_eq(live.get(&self.position)?.as_ref(), self) {
            return None;
        }
        action()
    }

    pub fn add_occupant(&self, world: &World, bee: &BeeEntity) {
        self.admit_bee(world, bee, || {});
    }

    pub(crate) fn admit_bee(
        &self,
        world: &World,
        bee: &BeeEntity,
        on_unleash_cancelled: impl FnOnce(),
    ) {
        // Reserve before dismounting or dropping the lead. A full or busy hive
        // must leave the incoming bee and its passengers untouched.
        let Some(_admission) = self.with_live_owner(world, || HiveReservation::reserve(Some(self)))
        else {
            return;
        };
        let entity = bee.get_entity();
        if self.occupant_count() >= MAX_OCCUPANTS {
            return;
        }
        // BlockChange fires before the live bee is removed. Reserve its UUID as
        // well as the hive so a listener cannot admit it to a second hive.
        let unavailable =
            || entity.removed.load(Relaxed) || !std::ptr::eq(entity.world.load().as_ref(), world);
        let Some(_bee_claim) = world
            .entity_index
            .try_claim_entity_uuid(entity.entity_uuid, unavailable)
        else {
            return;
        };
        let Some(leash) = entity.prepare_leash_drop() else {
            on_unleash_cancelled();
            return;
        };
        let mut data = NbtCompound::new();
        bee.write_nbt(&mut data);
        data.child_tags
            .retain(|key, _| !IGNORED_BEE_TAGS.contains(&key.as_ref()));
        let occupant = BeesImpl::bee_occupant(data, 0);
        // Unleash listeners may have removed or replaced this hive.
        let Some((finish_removal, drop_lead)) = self.with_live_owner(world, || {
            let mut stored = self
                .bees
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.reservation.load(Relaxed) != ACTIVE
                || stored.len() >= MAX_OCCUPANTS
                || unavailable()
            {
                return None;
            }
            // Dimension transfers use the same removal claim. From here on,
            // callbacks must see the bee as committed to this hive.
            let finish = leash.commit(|| world.claim_hive_admission(bee))?;
            stored.push(occupant);
            Some(finish)
        }) else {
            return;
        };
        drop_lead();
        // Passengers are excluded from the saved occupant. Unlink them only
        // once the hive has accepted the bee.
        if let Some(vehicle) = entity.get_vehicle() {
            vehicle.get_entity().remove_passenger_sync(entity.entity_id);
        }
        let passengers = entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            entity.remove_passenger_sync(passenger.get_entity().entity_id);
        }
        if let Some(pos) = bee.saved_flower_pos() {
            let has_flower = self
                .flower_pos
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some();
            if !has_flower
                || world
                    .random
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .next_bool()
            {
                *self
                    .flower_pos
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pos);
            }
        }
        world.play_sound(
            Sound::BlockBeehiveEnter,
            SoundCategory::Blocks,
            &self.position.to_f64(),
        );
        let state = world.get_block_state(&self.position);
        world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            self.position.to_centered_f64(),
            &GameEventContext::new(Some(bee), Some(state)),
        );
        finish_removal();
        self.dirty.store(true, Relaxed);
    }

    pub fn empty_all_living_from_hive(
        &self,
        world: &Arc<World>,
        state: BlockStateId,
        player: Option<&Arc<Player>>,
    ) {
        let released = self.release_all_occupants(world, state, BeeReleaseStatus::Emergency);
        let Some(player) = player else {
            return;
        };
        let player_pos = player.get_entity().pos.load();
        let sedated = CampfireBlock::is_smokey_pos(world, &self.position);
        for bee in released {
            if bee
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&player_pos)
                <= 16.0
            {
                if sedated {
                    bee.cannot_enter_hive_ticks
                        .store(MIN_TICKS_BEFORE_REENTERING_HIVE, Relaxed);
                } else {
                    bee.set_mob_target(Some(player.clone()), TargetReason::Angry);
                }
            }
        }
    }

    fn release_all_occupants(
        &self,
        world: &Arc<World>,
        state: BlockStateId,
        status: BeeReleaseStatus,
    ) -> Vec<Arc<BeeEntity>> {
        let candidates = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if candidates.is_empty() {
            return Vec::new();
        }
        let flower = *self
            .flower_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut spawned = Vec::new();
        let mut expected = state;
        for entry in candidates {
            let Some(_claim) = self.with_live_owner(world, || self.claim_occupant(&entry)) else {
                continue;
            };
            let released = entry.extract_compound().and_then(|occupant| {
                self.release_occupant(world, state, occupant, &mut expected, status, flower)
            });
            if let Some(bee) = released {
                spawned.push(bee);
            }
        }
        spawned
    }

    fn tick_occupants(&self, world: &Arc<World>, state: BlockStateId) {
        let ready = {
            let mut bees = self
                .bees
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if bees.is_empty() || self.reservation.load(Relaxed) != 0 {
                return;
            }
            let mut ready = Vec::new();
            for entry in bees.iter_mut() {
                if let NbtTag::Compound(occupant) = entry {
                    let old_ticks = occupant
                        .get_int("ticks_in_hive")
                        .or_else(|| occupant.get_int("TicksInHive"))
                        .unwrap_or_default();
                    let minimum = occupant
                        .get_int("min_ticks_in_hive")
                        .or_else(|| occupant.get_int("MinOccupationTicks"))
                        .unwrap_or(BeesImpl::MIN_OCCUPATION_TICKS_NECTARLESS);
                    occupant.put_int("ticks_in_hive", old_ticks.saturating_add(1));
                    if old_ticks > minimum {
                        ready.push(entry.clone());
                    }
                }
            }
            ready
        };
        if ready.is_empty() || world.bees_stay_in_hive(&self.position) {
            return;
        }
        let props = BeeNestLikeProperties::from_state_id(state);
        let entrance = self.position.offset(props.facing.to_offset());
        if !world.get_block_state(&entrance).collision_shapes.is_empty() {
            return;
        }
        let flower = *self
            .flower_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Vanilla computes every delivery from the tick-start state. Only our own
        // successful writes can change the expected state between spawn callbacks.
        let mut expected = state;
        for entry in ready {
            let Some(_claim) = self.with_live_owner(world, || self.claim_occupant(&entry)) else {
                continue;
            };
            if let Some(occupant) = entry.extract_compound() {
                let has_nectar = occupant
                    .get_compound("entity_data")
                    .or_else(|| occupant.get_compound("EntityData"))
                    .and_then(|d| d.get_bool("HasNectar"))
                    .unwrap_or(false);
                let status = if has_nectar {
                    BeeReleaseStatus::HoneyDelivered
                } else {
                    BeeReleaseStatus::BeeReleased
                };
                self.release_occupant(world, state, occupant, &mut expected, status, flower);
            }
        }
    }

    fn claim_occupant(&self, target: &NbtTag) -> Option<HiveReservation<'_>> {
        let claim = HiveReservation::reserve(Some(self))?;
        let bees = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        bees.contains(target).then_some(claim)
    }

    // Keep the bee serializable through the spawn event. Unload unpublishes the
    // chunk before saving, so either the save sees the bee or the spawn owns it.
    fn commit_release(&self, world: &World, occupant: &NbtCompound) -> bool {
        self.with_live_owner(world, || {
            let mut bees = self
                .bees
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.reservation.load(Relaxed) != ACTIVE {
                return None;
            }
            let index = bees
                .iter()
                .position(|entry| entry.extract_compound() == Some(occupant))?;
            bees.remove(index);
            self.dirty.store(true, Relaxed);
            Some(())
        })
        .is_some()
    }

    fn release_occupant(
        &self,
        world: &Arc<World>,
        state: BlockStateId,
        occupant: &NbtCompound,
        expected: &mut BlockStateId,
        status: BeeReleaseStatus,
        flower: Option<BlockPos>,
    ) -> Option<Arc<BeeEntity>> {
        if world.bees_stay_in_hive(&self.position) && status != BeeReleaseStatus::Emergency {
            return None;
        }
        let block = Block::from_state_id(state);
        let mut props = BeeNestLikeProperties::from_state_id(state);
        let facing = props.facing.to_offset();
        let entrance = self.position.offset(facing);
        let front_blocked = !world.get_block_state(&entrance).collision_shapes.is_empty();
        if front_blocked && status != BeeReleaseStatus::Emergency {
            return None;
        }
        let bee = self.restore_occupant(world, occupant)?;
        if let Some(flower) = flower
            && bee.saved_flower_pos().is_none()
        {
            let copy_flower = world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next_f32()
                < 0.9;
            if copy_flower {
                bee.set_saved_flower_pos(flower);
            }
        }
        if status == BeeReleaseStatus::HoneyDelivered {
            bee.drop_off_nectar();
        }
        let entity = bee.get_entity();
        let exit_distance = if front_blocked {
            0.0
        } else {
            0.55 + f64::from(entity.width() / 2.0)
        };
        let pos = self.position.to_centered_f64().add_raw(
            f64::from(facing.x) * exit_distance,
            -f64::from(entity.height() / 2.0),
            f64::from(facing.z) * exit_distance,
        );
        entity.set_pos(pos);
        if !world.spawn_entity_with(bee.clone(), || {
            if !self.commit_release(world, occupant) {
                return false;
            }
            if status == BeeReleaseStatus::HoneyDelivered
                && block.has_tag(&tag::Block::MINECRAFT_BEEHIVES)
                && props.honey_level < MAX_HONEY_LEVEL
            {
                let bonus = world
                    .random
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .next_bounded_i32(100)
                    == 0;
                let increase = if bonus { 2 } else { 1 };
                props.honey_level = (props.honey_level + increase).min(MAX_HONEY_LEVEL);
                let next = props.to_state_id(block);
                if world
                    .set_block_state_if(&self.position, next, BlockFlags::NOTIFY_ALL, |current| {
                        current == *expected
                            && world
                                .get_live_block_entity(&self.position)
                                .is_some_and(|entity| {
                                    entity
                                        .as_any()
                                        .downcast_ref::<Self>()
                                        .is_some_and(|hive| std::ptr::eq(hive, self))
                                })
                    })
                    .is_some()
                {
                    *expected = next;
                }
            }
            let center = self.position.to_centered_f64();
            world.play_sound(Sound::BlockBeehiveExit, SoundCategory::Blocks, &center);
            let current_state = world.get_block_state(&self.position);
            world.emit_game_event_with_context(
                GameEvent::BlockChange.name(),
                center,
                &GameEventContext::new(Some(bee.as_ref()), Some(current_state)),
            );
            true
        }) {
            return None;
        }
        Some(bee)
    }

    pub(crate) fn has_living_occupants(&self) -> bool {
        let bees = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        bees.iter().any(|entry| {
            entry
                .extract_compound()
                .and_then(Self::inhabitant_data)
                .is_some()
        })
    }

    fn inhabitant_data(occupant: &NbtCompound) -> Option<&NbtCompound> {
        let data = occupant
            .get_compound("entity_data")
            .or_else(|| occupant.get_compound("EntityData"))?;
        // Creative inventory updates used to lose the bee's type on decode.
        let entity_type = EntityType::from_name(data.get_string("id").unwrap_or("minecraft:bee"))?;
        entity_type
            .has_tag(&tag::EntityType::MINECRAFT_BEEHIVE_INHABITORS)
            .then_some(data)
    }

    fn restore_occupant(
        &self,
        world: &Arc<World>,
        occupant: &NbtCompound,
    ) -> Option<Arc<BeeEntity>> {
        let mut data = Self::inhabitant_data(occupant)?.clone();
        data.child_tags
            .retain(|key, _| !IGNORED_BEE_TAGS.contains(&key.as_ref()));
        let ticks = occupant
            .get_int("ticks_in_hive")
            .or_else(|| occupant.get_int("TicksInHive"))
            .unwrap_or_default()
            .max(0);
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            self.position.to_centered_f64(),
            &EntityType::BEE,
        ));
        bee.read_nbt_non_mut(&data);
        bee.set_hive_pos(self.position);
        bee.get_entity().set_has_no_gravity(true);
        if !bee.is_age_locked() {
            let age = bee.get_entity().age.load(Relaxed);
            bee.set_age(if age < 0 {
                age.saturating_add(ticks).min(0)
            } else {
                age.saturating_sub(ticks).max(0)
            });
        }
        let mob = &bee.mob_entity;
        mob.love_ticks.store(
            mob.love_ticks.load(Relaxed).saturating_sub(ticks).max(0),
            Relaxed,
        );
        Some(bee)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::api::events::entity::entity_unleash::EntityUnleashEvent;
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, entity::entity_spawn::EntitySpawnEvent},
    };
    use crate::server::Server;

    use crate::plugin::api::events::block::block_break::BlockBreakEvent;
    use pumpkin_util::GameMode;
    struct AdmitBee {
        attempt: AtomicUsize,
        switch_mode: AtomicBool,
    }
    impl EventRwHandler<BlockBreakEvent> for AdmitBee {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            let attempt = self.attempt.fetch_add(1, Relaxed);
            match attempt % 3 {
                0 => event.cancelled = true,
                1 => {
                    assert!(!event.drop);
                    let owner = event
                        .world
                        .get_live_block_entity(&event.block_position)
                        .unwrap();
                    let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>().unwrap();
                    let bee = BeeEntity::new(Entity::new(
                        event.world.clone(),
                        event.block_position.to_centered_f64(),
                        &EntityType::BEE,
                    ));
                    assert!(event.world.spawn_entity(bee.clone()));
                    hive.add_occupant(&event.world, &bee);
                    assert_eq!(hive.occupant_count(), 1);
                    if self.switch_mode.load(Relaxed) {
                        assert!(
                            event
                                .player
                                .as_ref()
                                .unwrap()
                                .set_gamemode(GameMode::Survival)
                        );
                    }
                }
                _ => {
                    assert!(event.drop);
                    event.drop = false;
                }
            }
            Box::pin(std::future::ready(()))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn creative_break_rechecks_hive_after_listener_admits_bee()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(104, 64, 104);
        let chunk = pos.chunk_position();
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        let player = server
            .spawn_simulated_player(
                &world,
                "Builder",
                pos.east().to_centered_f64(),
                GameMode::Creative,
            )
            .await?;
        let listener = Arc::new(AdmitBee {
            attempt: AtomicUsize::new(0),
            switch_mode: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        let mut silk = ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND_AXE);
        silk.add_enchantment(&Enchantment::SILK_TOUCH, 1);
        player.player().inventory().set_held_item(silk);
        for switch_mode in [false, true] {
            listener.switch_mode.store(switch_mode, Relaxed);
            for block in [&Block::BEEHIVE, &Block::BEE_NEST] {
                player.player().set_gamemode(GameMode::Creative);
                world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
                let original = world.get_live_block_entity(&pos).unwrap();
                let mine = || player.player().break_block(&world, &pos);
                assert!(!mine());
                assert!(
                    !mine(),
                    "the original drop decision no longer matches the hive"
                );
                let owner = world.get_live_block_entity(&pos).unwrap();
                assert!(Arc::ptr_eq(&original, &owner));
                assert_eq!(
                    owner
                        .as_any()
                        .downcast_ref::<BeehiveBlockEntity>()
                        .unwrap()
                        .occupant_count(),
                    1
                );
                assert!(mine(), "explicit drop suppression must still work");
                assert_eq!(world.get_block_state_id(&pos), BlockStateId::AIR);
            }
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hive_admission_cannot_duplicate_in_same_hive() -> Result<(), Box<dyn std::error::Error>>
    {
        check_reentrant_admission(0).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hive_admission_cannot_duplicate_in_another_hive()
    -> Result<(), Box<dyn std::error::Error>> {
        check_reentrant_admission(1).await
    }

    async fn check_reentrant_admission(target: usize) -> Result<(), Box<dyn std::error::Error>> {
        use crate::plugin::api::events::world::generic_game::GenericGameEvent;
        struct RetryEntry {
            bee: Arc<BeeEntity>,
            hives: [Arc<BeehiveBlockEntity>; 2],
            target: usize,
            attempted: AtomicBool,
        }
        impl EventRwHandler<GenericGameEvent> for RetryEntry {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut GenericGameEvent,
            ) -> BoxFuture<'a, ()> {
                if event.event_key == GameEvent::BlockChange.name()
                    && !self.attempted.swap(true, Relaxed)
                {
                    let world = self.bee.get_entity().world.load();
                    self.hives[self.target].add_occupant(&world, &self.bee);
                }
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(104, 64, 104);
        let key = pos.chunk_position();
        world.level.loaded_chunks.insert(
            key,
            pumpkin_world::chunk::ChunkData::empty_sync(key.x, key.y),
        );
        let state = Block::BEEHIVE.default_state.id;
        let hives = [pos, pos.east()].map(|at| {
            world.set_block_state(&at, state, BlockFlags::NOTIFY_ALL);
            let hive = Arc::new(BeehiveBlockEntity::new(at));
            world.add_block_entity(hive.clone());
            hive
        });
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        assert!(world.spawn_entity(bee.clone()));
        let listener = Arc::new(RetryEntry {
            bee: bee.clone(),
            hives,
            target,
            attempted: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        listener.hives[0].add_occupant(&world, &bee);
        assert!(listener.attempted.load(Relaxed));
        assert!(world.get_entity_by_id(bee.get_entity().entity_id).is_none());
        assert_eq!(
            listener.hives.each_ref().map(|hive| hive.occupant_count()),
            [1, 0]
        );
        for hive in &listener.hives {
            hive.empty_all_living_from_hive(&world, state, None);
            assert!(hive.is_empty());
        }
        let bounds = pumpkin_util::math::boundingbox::BoundingBox::new(
            pos.to_f64().add_raw(-3., -3., -3.),
            pos.to_f64().add_raw(3., 3., 3.),
        );
        assert_eq!(
            world
                .get_entities_of_type_at_box(&bounds, |kind| kind == &EntityType::BEE)
                .len(),
            1
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hive_admission_prevents_dimension_transfer_from_duplicating_bees()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::plugin::api::events::world::generic_game::GenericGameEvent;
        use pumpkin_data::dimension::Dimension;

        struct TransferBee {
            bee: Arc<BeeEntity>,
            destination: Arc<World>,
            attempted: AtomicBool,
        }

        impl EventRwHandler<GenericGameEvent> for TransferBee {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut GenericGameEvent,
            ) -> BoxFuture<'a, ()> {
                if event.event_key == GameEvent::BlockChange.name()
                    && !self.attempted.swap(true, Relaxed)
                {
                    self.bee
                        .teleport(event.position, None, None, self.destination.clone());
                }
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let end_folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let end = crate::entity::ai::test_support::world_in_dimension(
            &end_folder,
            Dimension::THE_END.clone(),
        );
        let pos = BlockPos::new(104, 64, 104);
        let key = pos.chunk_position();
        world.level.loaded_chunks.insert(
            key,
            pumpkin_world::chunk::ChunkData::empty_sync(key.x, key.y),
        );
        let state = Block::BEEHIVE.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let owner = world.get_live_block_entity(&pos).unwrap();
        let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>().unwrap();
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        assert!(world.spawn_entity(bee.clone()));
        let listener = Arc::new(TransferBee {
            bee: bee.clone(),
            destination: end.clone(),
            attempted: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        hive.add_occupant(&world, &bee);
        assert!(listener.attempted.load(Relaxed));
        assert_eq!(hive.occupant_count(), 1);
        hive.empty_all_living_from_hive(&world, state, None);
        assert!(hive.is_empty());
        let bounds = pumpkin_util::math::boundingbox::BoundingBox::new(
            pos.to_f64().add_raw(-3., -3., -3.),
            pos.to_f64().add_raw(3., 3., 3.),
        );
        let counts = [&world, &end].map(|level| {
            level
                .get_entities_of_type_at_box(&bounds, |kind| kind == &EntityType::BEE)
                .len()
        });
        assert_eq!(counts, [1, 0]);
        end.level.shutdown().await;
        server.shutdown().await;
        Ok(())
    }

    struct BreakOnUnleash {
        pos: BlockPos,
        attempt: AtomicUsize,
    }

    impl EventRwHandler<EntityUnleashEvent> for BreakOnUnleash {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut EntityUnleashEvent,
        ) -> BoxFuture<'a, ()> {
            match self.attempt.fetch_add(1, Relaxed) {
                0 => {
                    event.cancelled = true;
                    return Box::pin(std::future::ready(()));
                }
                1 => {}
                _ => return Box::pin(std::future::ready(())),
            }
            let world =
                server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
            let mut silk = ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND_AXE);
            silk.add_enchantment(&Enchantment::SILK_TOUCH, 1);
            assert!(!world.break_block_naturally(
                &self.pos,
                Some(silk),
                false,
                BlockFlags::NOTIFY_ALL
            ));
            // Direct block replacement can still detach the owner during admission.
            world.set_block_state(&self.pos, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
            Box::pin(std::future::ready(()))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hive_removed_during_entry_leaves_the_bee_alive()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(104, 64, 104);
        let chunk = pos.chunk_position();
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        world.set_block_state(
            &pos,
            Block::BEEHIVE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let hive = Arc::new(BeehiveBlockEntity::new(pos));
        world.add_block_entity(hive.clone());
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        world.spawn_entity(bee.clone());
        let holder = server
            .spawn_simulated_player(
                &world,
                "Keeper",
                pos.east().to_centered_f64(),
                pumpkin_util::GameMode::Survival,
            )
            .await?;
        assert!(
            bee.get_entity()
                .attach_leash(&(holder.player().clone() as Arc<dyn EntityBase>))
        );
        let passenger = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        assert!(world.spawn_entity(passenger.clone()));
        assert!(
            bee.get_entity()
                .add_passenger_forced(bee.clone(), passenger.clone())
        );
        server.plugin_manager.register_blocking(
            Arc::new(BreakOnUnleash {
                pos,
                attempt: AtomicUsize::new(0),
            }),
            EventPriority::Normal,
            None,
        );
        hive.add_occupant(&world, &bee);
        assert!(hive.is_empty());
        assert!(bee.get_entity().is_leashed());
        assert!(bee.has_passenger(passenger.as_ref()));
        assert_eq!(
            passenger
                .get_entity()
                .get_vehicle()
                .unwrap()
                .get_entity()
                .entity_id,
            bee.get_entity().entity_id
        );
        assert!(world.get_entity_by_id(bee.get_entity().entity_id).is_some());
        hive.add_occupant(&world, &bee);
        assert_eq!(world.get_block_state_id(&pos), BlockStateId::AIR);
        assert!(world.get_entity_by_id(bee.get_entity().entity_id).is_some());
        assert!(hive.is_empty());
        assert!(bee.get_entity().is_leashed());
        assert!(bee.has_passenger(passenger.as_ref()));
        world.set_block_state(
            &pos,
            Block::BEEHIVE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let replacement = world.get_live_block_entity(&pos).unwrap();
        let replacement = replacement
            .as_any()
            .downcast_ref::<BeehiveBlockEntity>()
            .unwrap();
        replacement.add_occupant(&world, &bee);
        assert_eq!(replacement.occupant_count(), 1);
        assert!(!bee.get_entity().is_leashed());
        assert!(!bee.has_passenger(passenger.as_ref()));
        assert!(passenger.get_entity().get_vehicle().is_none());
        assert!(
            world
                .get_entity_by_id(passenger.get_entity().entity_id)
                .is_some()
        );
        server.shutdown().await;
        Ok(())
    }

    // Pause at the owner check after loot preparation, or signal an earlier rejection.
    struct PausedHive {
        hive: BeehiveBlockEntity,
        pause: Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    }

    impl PausedHive {
        fn checkpoint(&self) {
            if let Some(tx) = self.pause.lock().unwrap().take() {
                tx.send(()).unwrap();
                tx.send(()).unwrap();
            }
        }
    }

    impl BlockEntity for PausedHive {
        fn get_position(&self) -> BlockPos {
            self.checkpoint();
            self.hive.position
        }

        fn resource_location(&self) -> &'static str {
            BeehiveBlockEntity::ID
        }

        fn write_nbt(&self, nbt: &mut NbtCompound) {
            self.hive.write_nbt(nbt);
        }

        fn from_nbt(_: &NbtCompound, _: BlockPos) -> Self {
            panic!("the paused hive is never loaded")
        }

        fn collect_loot_components(&self, stack: &mut ItemStack, tool: Option<&ItemStack>) {
            self.hive.collect_loot_components(stack, tool);
        }

        fn as_any(&self) -> &dyn std::any::Any {
            &self.hive
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restored_bee_cannot_be_lost_to_prepared_loot() -> Result<(), Box<dyn std::error::Error>>
    {
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::GameMode;
        use std::sync::mpsc::sync_channel;
        use std::time::Duration;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(104, 64, 104);
        let chunk = pos.chunk_position();
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        let player = server
            .spawn_simulated_player(
                &world,
                "Builder",
                pos.east().to_centered_f64(),
                GameMode::Creative,
            )
            .await?;
        let mut removed = Vec::new();
        for creative in [true, false] {
            world.set_block_state(
                &pos,
                Block::BEEHIVE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            let owner = Arc::new(PausedHive {
                hive: BeehiveBlockEntity::new(pos),
                pause: Mutex::new(None),
            });
            let bee = BeesImpl::bee_occupant(NbtCompound::new(), 0);
            owner.hive.bees.lock().unwrap().push(bee.clone());
            world.add_block_entity(owner.clone());
            let claim = owner.hive.claim_occupant(&bee).unwrap();
            let (tx, rx) = sync_channel(0);
            *owner.pause.lock().unwrap() = Some(tx);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let result = if creative {
                        world
                            .mine_block(
                                &pos,
                                player.player(),
                                BlockFlags::NOTIFY_ALL,
                                ItemStack::EMPTY,
                            )
                            .is_some()
                    } else {
                        let mut silk = ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND_AXE);
                        silk.add_enchantment(&Enchantment::SILK_TOUCH, 1);
                        world.break_block_naturally(&pos, Some(silk), false, BlockFlags::NOTIFY_ALL)
                    };
                    owner.checkpoint();
                    removed.push(result);
                });
                rx.recv_timeout(Duration::from_secs(5)).unwrap();
                drop(claim);
                rx.recv_timeout(Duration::from_secs(5)).unwrap();
            });
            assert_eq!(owner.hive.bees.lock().unwrap().len(), 1);
        }
        assert_eq!(removed, [false, false]);
        server.shutdown().await;
        Ok(())
    }

    struct UnloadDuringRelease {
        pos: BlockPos,
        cancel: bool,
        unload: AtomicBool,
    }

    impl EventRwHandler<EntitySpawnEvent> for UnloadDuringRelease {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            use pumpkin_world::level::ChunkSaveHook;
            if event.entity_type == EntityType::BEE.id.to_string()
                && self.unload.swap(false, Relaxed)
            {
                let (_, chunk) = event
                    .world
                    .level
                    .loaded_chunks
                    .remove(&self.pos.chunk_position())
                    .unwrap();
                event.world.before_chunk_save(&chunk, true);
                event.cancelled = self.cancel;
            }
            Box::pin(std::future::ready(()))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unload_during_bee_release_cancelled() -> Result<(), Box<dyn std::error::Error>> {
        check_unload_during_release(true).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unload_during_bee_release_approved() -> Result<(), Box<dyn std::error::Error>> {
        check_unload_during_release(false).await
    }

    async fn check_unload_during_release(cancel: bool) -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::level::ChunkSaveHook;
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(104, 64, 104);
        let key = pos.chunk_position();
        let state = Block::BEEHIVE.default_state.id;
        let listener = Arc::new(UnloadDuringRelease {
            pos,
            cancel,
            unload: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        let bounds = pumpkin_util::math::boundingbox::BoundingBox::new(
            pos.to_f64().add_raw(-3., -3., -3.),
            pos.to_f64().add_raw(3., 3., 3.),
        );

        let chunk = pumpkin_world::chunk::ChunkData::empty_sync(key.x, key.y);
        world.level.loaded_chunks.insert(key, chunk.clone());
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let owner = world.get_live_block_entity(&pos).unwrap();
        let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>().unwrap();
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        world.spawn_entity(bee.clone());
        hive.add_occupant(&world, &bee);

        listener.unload.store(true, Relaxed);
        hive.empty_all_living_from_hive(&world, state, None);
        assert!(!listener.unload.load(Relaxed));
        assert!(world.get_live_block_entity(&pos).is_none());
        let saved_count = || {
            chunk.pending_block_entities.lock().unwrap()[&pos]
                .get_list("bees")
                .unwrap()
                .len()
        };
        assert_eq!(
            (saved_count(), world.get_entities_at_box(&bounds).len()),
            (1, 0)
        );
        world.level.loaded_chunks.insert(key, chunk.clone());
        let restored = world.get_existing_block_entity(&pos).unwrap();
        let restored = restored
            .as_any()
            .downcast_ref::<BeehiveBlockEntity>()
            .unwrap();
        restored.empty_all_living_from_hive(&world, state, None);
        world.level.loaded_chunks.remove(&key);
        world.before_chunk_save(&chunk, true);
        assert_eq!(saved_count(), 0);
        let bees = world.get_entities_at_box(&bounds);
        assert_eq!(bees.len(), 1);
        assert_eq!(bees[0].get_entity().entity_type, &EntityType::BEE);

        server.shutdown().await;
        Ok(())
    }

    struct BreakDuringRelease {
        pos: BlockPos,
        incoming: Arc<BeeEntity>,
        creative: Arc<Player>,
        miner: Arc<Player>,
        attempts: AtomicUsize,
    }

    impl EventRwHandler<EntitySpawnEvent> for BreakDuringRelease {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            if event.entity_type == EntityType::BEE.id.to_string() {
                let owner = event.world.get_live_block_entity(&self.pos).unwrap();
                let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>().unwrap();
                hive.add_occupant(&event.world, &self.incoming);
                assert!(self.incoming.get_entity().is_leashed());
                let bounds = pumpkin_util::math::boundingbox::BoundingBox::new(
                    self.incoming.get_entity().pos.load().add_raw(-3., -3., -3.),
                    self.incoming.get_entity().pos.load().add_raw(3., 3., 3.),
                );
                assert!(
                    event
                        .world
                        .get_entities_of_type_at_box(&bounds, |kind| kind == &EntityType::ITEM)
                        .is_empty()
                );
                let mut silk = ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND_AXE);
                silk.add_enchantment(&Enchantment::SILK_TOUCH, 1);
                for (player, tool) in [(&self.creative, ItemStack::EMPTY), (&self.miner, &silk)] {
                    assert!(
                        event
                            .world
                            .mine_block(&self.pos, player, BlockFlags::NOTIFY_ALL, tool)
                            .is_none()
                    );
                }
                assert!(!event.world.break_block_naturally(
                    &self.pos,
                    Some(silk),
                    false,
                    BlockFlags::NOTIFY_ALL
                ));
                self.attempts.fetch_add(1, Relaxed);
                event.cancelled = true;
            }
            Box::pin(std::future::ready(()))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_release_survives_nested_hive_breaks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::world::explosion::{BlockInteraction, Explosion};
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::GameMode;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(104, 64, 104);
        let chunk = pos.chunk_position();
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        let state = Block::BEEHIVE.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let hive = Arc::new(BeehiveBlockEntity::new(pos));
        world.add_block_entity(hive.clone());
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        world.spawn_entity(bee.clone());
        hive.add_occupant(&world, &bee);
        let miner = server
            .spawn_simulated_player(
                &world,
                "Miner",
                pos.east().to_centered_f64(),
                GameMode::Survival,
            )
            .await?;
        let creative = server
            .spawn_simulated_player(
                &world,
                "Builder",
                pos.west().to_centered_f64(),
                GameMode::Creative,
            )
            .await?;
        let incoming = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64().add_raw(0., 0., 6.),
            &EntityType::BEE,
        ));
        assert!(world.spawn_entity(incoming.clone()));
        assert!(
            incoming
                .get_entity()
                .attach_leash(&(miner.player().clone() as Arc<dyn EntityBase>))
        );
        let listener = Arc::new(BreakDuringRelease {
            incoming,
            pos,
            creative: creative.player().clone(),
            miner: miner.player().clone(),
            attempts: AtomicUsize::new(0),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        assert!(
            world
                .mine_block(
                    &pos,
                    miner.player(),
                    BlockFlags::NOTIFY_ALL,
                    ItemStack::EMPTY
                )
                .is_none()
        );
        assert_eq!(listener.attempts.load(Relaxed), 1);
        assert_eq!(hive.occupant_count(), 1);
        let wither = crate::entity::boss::wither::WitherEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::WITHER,
        ));
        Explosion::new(2.0, pos.to_centered_f64(), BlockInteraction::Destroy)
            .with_source(wither.as_ref())
            .explode(&world);
        assert_eq!(listener.attempts.load(Relaxed), 2);
        assert_eq!(world.get_block_state_id(&pos), state);
        assert_eq!(hive.occupant_count(), 1);
        assert!(world.is_registered_block_entity(&(hive as Arc<dyn BlockEntity>)));
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn failed_release_restores_over_capacity_nbt_in_order() {
        let mut saved = NbtCompound::new();
        let entries: Vec<_> = (0..4)
            .map(|ticks| {
                let mut entry = NbtCompound::new();
                entry.put_int("ticks_in_hive", ticks);
                NbtTag::Compound(entry)
            })
            .collect();
        saved.put_list("bees", entries.clone());
        let hive = BeehiveBlockEntity::from_nbt(&saved, BlockPos::new(0, 0, 0));
        assert!(!hive.is_full());
        let claim = hive.claim_occupant(&entries[1]).unwrap();
        drop(claim);
        let mut restored = NbtCompound::new();
        hive.write_nbt(&mut restored);
        assert_eq!(restored.get_list("bees"), Some(entries.as_slice()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_bee_spawn_keeps_nectar_without_adding_honey()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::dimension::Dimension;

        struct Cancel(AtomicBool);
        impl EventRwHandler<EntitySpawnEvent> for Cancel {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut EntitySpawnEvent,
            ) -> BoxFuture<'a, ()> {
                event.cancelled = self.0.load(Relaxed);
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(104, 64, 104);
        let chunk = pos.chunk_position();
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        world.set_time_of_day(6000)?;
        let state = Block::BEE_NEST.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let hive = Arc::new(BeehiveBlockEntity::new(pos));
        world.add_block_entity(hive.clone());
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        bee.set_has_nectar(true);
        world.spawn_entity(bee.clone());
        hive.add_occupant(&world, &bee);
        let player = server
            .spawn_simulated_player(
                &world,
                "Miner",
                pos.east().to_centered_f64(),
                pumpkin_util::GameMode::Survival,
            )
            .await?;
        let cancel = Arc::new(Cancel(AtomicBool::new(true)));
        server
            .plugin_manager
            .register_blocking(cancel.clone(), EventPriority::Normal, None);
        for _ in 0..BeesImpl::MIN_OCCUPATION_TICKS_NECTAR + 3 {
            hive.tick(&world);
        }
        assert_eq!(hive.occupant_count(), 1);
        assert_eq!(world.get_block_state_id(&pos), state);
        let wither = crate::entity::boss::wither::WitherEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::WITHER,
        ));
        assert!(
            world
                .break_block_if_state(&pos, state, BlockFlags::NOTIFY_ALL, Some(wither.as_ref()))
                .is_none()
        );
        assert_eq!(world.get_block_state_id(&pos), state);
        assert_eq!(hive.occupant_count(), 1);
        assert!(
            world
                .mine_block(
                    &pos,
                    player.player(),
                    BlockFlags::NOTIFY_ALL,
                    ItemStack::EMPTY
                )
                .is_none()
        );
        assert_eq!(world.get_block_state_id(&pos), state);
        assert_eq!(hive.occupant_count(), 1);
        cancel.0.store(false, Relaxed);
        hive.tick(&world);
        assert!(hive.is_empty());
        assert!(
            BeeNestLikeProperties::from_state_id(world.get_block_state_id(&pos)).honey_level > 0
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn wither_break_releases_bees_without_an_explosion()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::boss::wither::WitherEntity;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        world.level.loaded_chunks.insert(
            pos.chunk_position(),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        let state = Block::BEEHIVE.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let hive = Arc::new(BeehiveBlockEntity::new(pos));
        world.add_block_entity(hive.clone());
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        world.spawn_entity(bee.clone());
        hive.add_occupant(&world, &bee);
        assert_eq!(hive.occupant_count(), 1);
        // An invalid occupant is ignored and must not make the hive indestructible.
        let mut data = NbtCompound::new();
        data.put_string("id", "minecraft:pig".to_string());
        let mut entry = NbtCompound::new();
        entry.put_compound("entity_data", data);
        hive.bees.lock().unwrap().push(NbtTag::Compound(entry));
        let wither = WitherEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::WITHER,
        ));
        assert!(
            world
                .break_block_if_state(&pos, state, BlockFlags::NOTIFY_ALL, Some(wither.as_ref()))
                .is_some()
        );
        assert_eq!(world.get_block_state_id(&pos), BlockStateId::AIR);
        assert!(
            world
                .entities
                .load()
                .iter()
                .any(|e| e.get_entity().entity_type == &EntityType::BEE)
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn nectar_occupant_waits_for_an_open_exit() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        let flower = pos.up();
        world.level.loaded_chunks.insert(
            pos.chunk_position(),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        world.set_time_of_day(6000)?;
        let mut props = BeeNestLikeProperties::default(&Block::BEEHIVE);
        props.honey_level = MAX_HONEY_LEVEL - 1;
        let state = props.to_state_id(&Block::BEEHIVE);
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let exit = pos.offset(props.facing.to_offset());
        world.set_block_state(&exit, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
        let hive = Arc::new(BeehiveBlockEntity::new(pos));
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        bee.set_has_nectar(true);
        bee.set_saved_flower_pos(flower);
        world.spawn_entity(bee.clone());
        hive.add_occupant(&world, &bee);
        assert!(hive.is_empty());
        assert!(world.get_entity_by_id(bee.get_entity().entity_id).is_some());
        world.add_block_entity(hive.clone());
        hive.add_occupant(&world, &bee);

        assert!(world.get_entity_by_id(bee.get_entity().entity_id).is_none());
        let mut saved = NbtCompound::new();
        hive.write_nbt(&mut saved);
        let Some(NbtTag::Compound(mut occupant)) = saved
            .get_list("bees")
            .and_then(|bees| bees.first())
            .cloned()
        else {
            return Err("hive did not save the bee".into());
        };
        assert_eq!(occupant.get_int("min_ticks_in_hive"), Some(2400));
        occupant.put_int("ticks_in_hive", 2401);
        saved.put_list("bees", vec![NbtTag::Compound(occupant)]);
        let previous = hive;
        let hive = Arc::new(BeehiveBlockEntity::from_nbt(&saved, pos));
        world.add_block_entity(hive.clone());
        previous.empty_all_living_from_hive(&world, state, None);
        assert_eq!(previous.occupant_count(), 1);
        hive.tick(&world);
        assert!(!hive.is_empty());
        assert_eq!(world.get_block_state_id(&pos), state);

        world.set_block_state(&exit, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
        hive.tick(&world);
        assert!(hive.is_empty());
        assert_eq!(
            BeeNestLikeProperties::from_state_id(world.get_block_state_id(&pos)).honey_level,
            5
        );
        let bounds = pumpkin_util::math::boundingbox::BoundingBox::new(
            pos.to_f64().add_raw(-2.0, -2.0, -2.0),
            pos.to_f64().add_raw(3.0, 3.0, 3.0),
        );
        let released = world.get_entities_at_box(&bounds);
        let [released] = released.as_slice() else {
            return Err("expected one released bee".into());
        };
        let released = released
            .cast_any()
            .downcast_ref::<BeeEntity>()
            .ok_or("expected a bee")?;
        assert_eq!(released.saved_flower_pos(), Some(flower));
        assert!(!released.has_nectar());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loot_components_require_silk_touch_and_pick_strips_bees_tag()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, block::block_drop_item::BlockDropItemEvent},
        };
        use crate::server::Server;
        use pumpkin_data::dimension::Dimension;

        struct ReplaceHive;
        impl EventRwHandler<BlockDropItemEvent> for ReplaceHive {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut BlockDropItemEvent,
            ) -> BoxFuture<'a, ()> {
                event
                    .world
                    .add_block_entity(Arc::new(BeehiveBlockEntity::new(event.block_pos)));
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(4, 64, 4);
        let flower = pos.up();
        world.level.loaded_chunks.insert(
            pos.chunk_position(),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        world.set_block_state(
            &pos,
            Block::BEEHIVE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let hive = Arc::new(BeehiveBlockEntity::new(pos));
        world.add_block_entity(hive.clone());
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        bee.set_saved_flower_pos(flower);
        world.spawn_entity(bee.clone());
        hive.add_occupant(&world, &bee);

        let mut plain_drop = ItemStack::new(1, &pumpkin_data::item::Item::BEEHIVE);
        hive.collect_loot_components(&mut plain_drop, Some(ItemStack::EMPTY));
        assert!(
            plain_drop
                .get_data_component::<BeesImpl>()
                .is_none_or(|b| b.bees.is_empty())
        );

        let mut silk_tool = ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND_AXE);
        silk_tool.enchant(&Enchantment::SILK_TOUCH, 1);
        server
            .plugin_manager
            .register_blocking(Arc::new(ReplaceHive), EventPriority::Normal, None);
        let drops = crate::block::finish_loot(
            &world,
            &Block::BEEHIVE,
            &pos,
            Some(&silk_tool),
            crate::block::RolledLoot {
                items: vec![plain_drop],
                block_entity: world.get_existing_block_entity(&pos),
            },
        );
        let silk_drop = drops.first().ok_or("missing hive drop")?;
        assert_eq!(
            silk_drop
                .get_data_component::<BeesImpl>()
                .map(|b| b.bees.len()),
            Some(1)
        );

        let mut pick_nbt = NbtCompound::new();
        hive.write_nbt(&mut pick_nbt);
        hive.remove_components_from_tag(&mut pick_nbt);
        assert!(pick_nbt.get_list("bees").is_none());
        assert!(pick_nbt.get_int_array("flower_pos").is_some());

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_nest_preserves_initial_bee_timers() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::world::generation_cache::WorldGenerationCache;
        use pumpkin_util::random::{RandomGenerator, legacy_rand::LegacyRand};
        use pumpkin_world::generation::feature::features::tree::decorator::beehive::BeehiveTreeDecorator;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let log = BlockPos::new(8, 64, 8);
        world.level.loaded_chunks.insert(
            log.chunk_position(),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        let mut cache = WorldGenerationCache::new(world.clone(), &log);
        let mut decorations = Vec::new();
        BeehiveTreeDecorator { probability: 1.0 }.generate(
            &mut cache,
            &mut RandomGenerator::Legacy(LegacyRand::from_seed(42)),
            &[log, log.up()],
            &[log.up().up()],
            &mut decorations,
        );
        cache.apply();
        let pos = decorations.first().ok_or("missing generated nest")?;
        let nest = world.get_block_entity(pos).ok_or("missing hive entity")?;
        let mut saved = NbtCompound::new();
        nest.write_nbt(&mut saved);
        let bees = saved.get_list("bees").ok_or("missing occupants")?;
        assert_eq!(bees.len(), 2);
        for (bee, ticks) in bees.iter().zip([364, 366]) {
            let entry = bee.extract_compound().ok_or("missing occupant data")?;
            assert_eq!(entry.get_int("ticks_in_hive"), Some(ticks));
            assert_eq!(entry.get_int("min_ticks_in_hive"), Some(600));
            assert_eq!(
                entry
                    .get_compound("entity_data")
                    .and_then(|data| data.get_string("id")),
                Some("minecraft:bee")
            );
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn fire_neighbor_releases_occupants_immediately() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::block::{BlockBehaviour, GetStateForNeighborUpdateArgs};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(6, 64, 6);
        world.level.loaded_chunks.insert(
            pos.chunk_position(),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        let state = Block::BEEHIVE.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let hive = Arc::new(BeehiveBlockEntity::new(pos));
        world.add_block_entity(hive.clone());
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        world.spawn_entity(bee.clone());
        hive.add_occupant(&world, &bee);
        assert_eq!(hive.occupant_count(), 1);

        let mut saved = NbtCompound::new();
        hive.write_nbt(&mut saved);
        let neighbor = pos.north();
        BeehiveBlock.get_state_for_neighbor_update(GetStateForNeighborUpdateArgs {
            world: &world,
            block: &Block::BEEHIVE,
            state_id: state,
            position: &pos,
            direction: pumpkin_data::BlockDirection::North,
            neighbor_position: &neighbor,
            neighbor_state_id: Block::FIRE.default_state.id,
        });
        assert!(hive.is_empty());

        let diagonal = pos.north().east().up();
        world.set_block_state(
            &diagonal,
            Block::FIRE.default_state.id,
            BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        assert_eq!(world.load_block_entity_nbt(pos, &saved), Some(true));
        let reloaded = world
            .get_block_entity(&pos)
            .ok_or("missing reloaded hive")?;
        let mut after = NbtCompound::new();
        reloaded.write_nbt(&mut after);
        assert_eq!(after.get_list("bees"), Some([].as_slice()));

        world.level.shutdown().await;
        Ok(())
    }
}
