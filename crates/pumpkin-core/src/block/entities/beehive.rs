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
    releasing: AtomicUsize,
    dirty: AtomicBool,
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
            releasing: AtomicUsize::new(0),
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
            releasing: AtomicUsize::new(0),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn occupant_count(&self) -> usize {
        self.bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
            + self.releasing.load(Relaxed)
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

    pub fn add_occupant(&self, world: &World, bee: &BeeEntity) {
        if self.occupant_count() >= MAX_OCCUPANTS || bee.get_entity().removed.load(Relaxed) {
            return;
        }
        let entity = bee.get_entity();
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
        entity.drop_leash();
        let mut data = NbtCompound::new();
        bee.write_nbt(&mut data);
        data.child_tags
            .retain(|key, _| !IGNORED_BEE_TAGS.contains(&key.as_ref()));
        let occupant = BeesImpl::bee_occupant(data, 0);
        let mut stored = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if stored.len() + self.releasing.load(Relaxed) >= MAX_OCCUPANTS {
            return;
        }
        stored.push(occupant);
        drop(stored);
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
        world.remove_entity(bee);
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
            let Some(claimed_idx) = self.claim_occupant(&entry) else {
                continue;
            };
            let released = entry.extract_compound().and_then(|occupant| {
                self.release_occupant(world, state, occupant, &mut expected, status, flower)
            });
            if let Some(bee) = released {
                spawned.push(bee);
                self.releasing.fetch_sub(1, Relaxed);
            } else {
                self.restore_claimed_occupant(claimed_idx, entry);
            }
        }
        if !spawned.is_empty() {
            self.dirty.store(true, Relaxed);
        }
        spawned
    }

    fn tick_occupants(&self, world: &Arc<World>, state: BlockStateId) {
        let ready = {
            let mut bees = self
                .bees
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if bees.is_empty() {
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
        let mut changed = false;
        // Vanilla computes every delivery from the tick-start state. Only our own
        // successful writes can change the expected state between spawn callbacks.
        let mut expected = state;
        for entry in ready {
            let Some(claimed_idx) = self.claim_occupant(&entry) else {
                continue;
            };
            let released = entry.extract_compound().is_some_and(|occupant| {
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
                self.release_occupant(world, state, occupant, &mut expected, status, flower)
                    .is_some()
            });
            if released {
                self.releasing.fetch_sub(1, Relaxed);
                changed = true;
            } else {
                self.restore_claimed_occupant(claimed_idx, entry);
            }
        }
        if changed {
            self.dirty.store(true, Relaxed);
        }
    }

    fn claim_occupant(&self, target: &NbtTag) -> Option<usize> {
        let mut bees = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let idx = bees.iter().position(|entry| entry == target)?;
        // Reserve the slot across spawn callbacks without holding the hive lock.
        self.releasing.fetch_add(1, Relaxed);
        bees.remove(idx);
        Some(idx)
    }

    fn restore_claimed_occupant(&self, preferred_idx: usize, entry: NbtTag) {
        let mut bees = self
            .bees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let idx = preferred_idx.min(bees.len());
        bees.insert(idx, entry);
        self.releasing.fetch_sub(1, Relaxed);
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
        self.releasing.load(Relaxed) != 0
            || bees.iter().any(|entry| {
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
        let index = hive.claim_occupant(&entries[1]).unwrap();
        hive.restore_claimed_occupant(index, entries[1].clone());
        let mut restored = NbtCompound::new();
        hive.write_nbt(&mut restored);
        assert_eq!(restored.get_list("bees"), Some(entries.as_slice()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_bee_spawn_keeps_nectar_without_adding_honey()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, entity::entity_spawn::EntitySpawnEvent},
        };
        use crate::server::Server;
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
        let hive = BeehiveBlockEntity::new(pos);
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        bee.set_has_nectar(true);
        bee.set_saved_flower_pos(flower);
        world.spawn_entity(bee.clone());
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
        let hive = Arc::new(BeehiveBlockEntity::from_nbt(&saved, pos));
        world.add_block_entity(hive.clone());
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
            vec![plain_drop],
            None,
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

    /// Drops a creative player's beehive, holding one bee, while `edit` listens.
    async fn creative_drops_with_listener(
        edit: fn(&mut Vec<ItemStack>),
    ) -> Result<Vec<ItemStack>, Box<dyn std::error::Error>> {
        use crate::plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, block::block_drop_item::BlockDropItemEvent},
        };
        use crate::server::Server;
        use pumpkin_data::dimension::Dimension;

        struct Listener(fn(&mut Vec<ItemStack>));
        impl EventRwHandler<BlockDropItemEvent> for Listener {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut BlockDropItemEvent,
            ) -> BoxFuture<'a, ()> {
                (self.0)(&mut event.items);
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        server.plugin_manager.register_blocking(
            Arc::new(Listener(edit)),
            EventPriority::Normal,
            None,
        );
        let mut stack = ItemStack::new(1, &pumpkin_data::item::Item::BEEHIVE);
        stack.set_data_component(BeesImpl {
            bees: vec![NbtTag::Compound(NbtCompound::new())],
        });

        let drops = crate::block::finish_creative_hive_drop(&world, &BlockPos::ZERO, None, stack);
        server.shutdown().await;
        Ok(drops)
    }

    fn bee_count(stack: &ItemStack) -> usize {
        stack
            .get_data_component::<BeesImpl>()
            .map_or(0, |hive| hive.bees.len())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_listener_cannot_multiply_creative_hive_bees()
    -> Result<(), Box<dyn std::error::Error>> {
        let drops = creative_drops_with_listener(|items| {
            let copy = items[0].copy_with_count(3);
            items[0].item_count = 2;
            items.push(copy);
        })
        .await?;
        let dropped: u8 = drops.iter().map(|drop| drop.item_count).sum();
        let with_bees: u8 = drops
            .iter()
            .filter(|drop| bee_count(drop) > 0)
            .map(|drop| drop.item_count)
            .sum();
        assert_eq!((dropped, with_bees), (5, 1));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_listener_sees_bees_and_keeps_them_across_a_hive_conversion()
    -> Result<(), Box<dyn std::error::Error>> {
        let drops = creative_drops_with_listener(|items| {
            if bee_count(&items[0]) == 1 {
                items[0] = items[0].transmute_copy(&pumpkin_data::item::Item::BEE_NEST, 1);
            }
        })
        .await?;
        let drop = drops.first().ok_or("missing hive drop")?;
        assert_eq!(drop.item, &pumpkin_data::item::Item::BEE_NEST);
        assert_eq!(bee_count(drop), 1);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_listener_can_empty_the_hive() -> Result<(), Box<dyn std::error::Error>> {
        let drops = creative_drops_with_listener(|items| {
            items[0].set_data_component(BeesImpl { bees: Vec::new() });
        })
        .await?;
        assert_eq!(drops.first().map(bee_count), Some(0));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_listener_can_empty_a_copied_hive() -> Result<(), Box<dyn std::error::Error>> {
        let drops = creative_drops_with_listener(|items| {
            let mut copy = items[0].copy_with_count(1);
            copy.set_data_component(BeesImpl { bees: Vec::new() });
            *items = vec![copy];
        })
        .await?;
        assert_eq!(drops.first().map(bee_count), Some(0));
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
