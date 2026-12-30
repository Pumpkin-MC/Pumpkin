//! Groups entities that can affect one another during a tick into islands.
//!
//! Two farms can share a region even when the mobs in one farm are well out
//! of reach of the other. If the farms are independent, the simulation pool
//! can tick their mobs in parallel. Within each island, entities tick in
//! their original list order so that a push from one mob can affect the next
//! mob's movement in the same tick.
//!
//! # What connects two entities?
//!
//! Distance alone isn't enough. Two mobs might both target the same player,
//! or one might step on a pressure plate that changes a block the other reads.
//! Both mobs belong to the same island in either case, even if the shared
//! target has no turn in the entity list.
//!
//! [`EntityReach::of`] describes what one entity can reach. [`resolve`] accounts
//! for the extra distance an entity might travel after a push. [`partition`]
//! then joins entities that can interact, directly or through a shared player,
//! entity or block change. The resulting islands apply only to this tick.
//!
//! # When to keep the original order
//!
//! The world keeps the original list order when an effect can reach beyond
//! the areas the planner checks or a plugin can observe the order of events.
//! Planning also has a limit on the number of checks. If the planner reaches
//! that limit, the caller can tick the original list without splitting it.

use std::collections::VecDeque;

use std::sync::Arc;

use pumpkin_data::{
    Block, attributes::Attributes, entity::EntityType, game_event::GameEvent, tag, tag::Taggable,
};
use pumpkin_util::math::{
    boundingbox::BoundingBox, get_section_cord, position::BlockPos, vector2::Vector2,
    vector3::Vector3,
};
use rustc_hash::FxHashMap;

use pumpkin_config::world::EntityIslandsConfig;
use pumpkin_world::chunk::CHUNK_WIDTH;

use crate::block::blocks::redstone::SIGNAL_MAX;
use crate::entity::{
    DelayedLeash, Entity, EntityBase,
    projectile::wind_charge::WindChargeEntity,
    tnt::TNTEntity,
    vehicle::{
        boat::{BoatEntity, PICKUP_RANGE},
        minecart::AbstractMinecart,
    },
    velocity_transfer::PUSH_STRENGTH,
};
use crate::plugin::api::events::block::block_physics::BlockPhysicsEvent;
use crate::plugin::api::events::entity::entity_combust::EntityCombustEvent;
use crate::plugin::api::events::entity::entity_teleport::EntityTeleportEvent;
use crate::plugin::api::events::{
    block::{
        block_break::BlockBreakEvent, block_destroy::BlockDestroyEvent,
        block_drop_item::BlockDropItemEvent, block_explode::BlockExplodeEvent,
        block_redstone::BlockRedstoneEvent, cauldron_level_change::CauldronLevelChangeEvent,
        entity_block_form::EntityBlockFormEvent,
    },
    entity::{
        EntityBreedEvent, EntityChangeBlockEvent, EntityDamageByBlockEvent,
        EntityDamageByEntityEvent, EntityDamageEvent, EntityDeathEvent, EntityDismountEvent,
        EntityExplodeEvent, EntityMountEvent, EntityPoseChangeEvent, EntityResurrectEvent,
        EntitySpawnEvent, EntityTargetEvent, EntityToggleSitEvent, ExplosionPrimeEvent,
        FireworkExplodeEvent, PigZombieAngerEvent, PlayerDeathEvent, StriderTemperatureChangeEvent,
        item_spawn::ItemSpawnEvent,
    },
    vehicle::{
        vehicle_damage::VehicleDamageEvent, vehicle_enter::VehicleEnterEvent,
        vehicle_exit::VehicleExitEvent, vehicle_move::VehicleMoveEvent,
        vehicle_update::VehicleUpdateEvent,
    },
    world::GenericGameEvent,
};
use crate::plugin::{PluginManager, server::packet::PacketSentEvent};
use crate::world::World;

/// Reach of same-tick neighbour updates: a full wire line, the powered block and one component.
pub(crate) const BLOCK_UPDATE_REACH: f64 = SIGNAL_MAX as f64 + 2.0;

/// Grid cell size for large boxes.
const CELL_SIZE: f64 = 16.0;
const SMALL_CELL_SIZE: f64 = 4.0;
const MIN_COLUMN_DENSITY: usize = 32;

/// Largest speed one `Entity.push` adds.
const PUSH_SPEED: f64 = PUSH_STRENGTH * std::f64::consts::SQRT_2;

/// Extra motion covered by the contact block scan.
const SCAN_SLACK: f64 = 0.5;

// A crossing may update a hook 41 blocks away, then run its redstone neighbors.
const TRIPWIRE_REACH: f64 = 41.0;

/// Minimum probe margin for conservative neighbour effects.
const PUSH_SLACK: f64 = 3.0 * PUSH_SPEED;

// Larger regions retain the conservative contact-write fallback.
const MAX_CONTACT_SECTIONS: i64 = 64;
const MAX_CONTACT_BLOCKS: usize = 4096;

// Cell operations and candidate visits allowed in each planning phase.
const MAX_PLANNING_WORK: usize = 262_144;

struct PlanningBudget {
    remaining: usize,
}

impl Default for PlanningBudget {
    fn default() -> Self {
        Self {
            remaining: MAX_PLANNING_WORK,
        }
    }
}

impl PlanningBudget {
    fn spend(&mut self, work: usize) -> Option<()> {
        self.remaining = self.remaining.checked_sub(work)?;
        Some(())
    }

    fn cells(
        &mut self,
        area: &BoundingBox,
        size: f64,
    ) -> Option<[std::ops::RangeInclusive<i32>; 2]> {
        // Block reads intentionally span all Y levels.
        if area.min.y.is_nan() || area.max.y.is_nan() || area.min.y > area.max.y {
            return None;
        }
        let x = cells_of(area.min.x, area.max.x, size)?;
        let z = cells_of(area.min.z, area.max.z, size)?;
        self.spend(cell_count(&x)?.checked_mul(cell_count(&z)?)?)?;
        Some([x, z])
    }
}

const MIN_PARALLEL_ENTITIES: usize = 16;
const SERIAL_PROBE_INTERVAL: u8 = 20;
const PARALLEL_SHARE_DIVISOR: usize = 4;

/// Decides when to try dividing the entity list again.
///
/// If most entities end up in one island, repeating the same checks each
/// tick costs more than it saves. A change in the number of entities lets
/// the planner try again sooner.
#[derive(Default)]
pub(in crate::world) struct Schedule {
    entity_count: usize,
    ticks_until_probe: u8,
}

impl Schedule {
    pub(in crate::world) const fn should_plan(&mut self, entity_count: usize) -> bool {
        if self.entity_count != entity_count {
            self.entity_count = entity_count;
            self.ticks_until_probe = 0;
        }
        if entity_count < MIN_PARALLEL_ENTITIES {
            return false;
        }
        if self.ticks_until_probe > 0 {
            self.ticks_until_probe -= 1;
            return false;
        }
        true
    }

    pub(in crate::world) const fn record_plan(&mut self, largest_island: usize) -> bool {
        // A dominant island leaves too little parallel work to pay for planning.
        let parallel =
            largest_island < self.entity_count - self.entity_count / PARALLEL_SHARE_DIVISOR;
        // Only the serial preference is cached; parallel ticks always use a fresh plan.
        self.ticks_until_probe = if parallel {
            0
        } else {
            SERIAL_PROBE_INTERVAL - 1
        };
        parallel
    }
}

/// Keep list order when a plugin can observe the order of entity ticks.
#[must_use]
pub(in crate::world) fn plugins_observe_entity_ticks(plugins: &PluginManager) -> bool {
    plugins.has_handlers::<EntityTargetEvent>()
        || plugins.has_handlers::<EntityCombustEvent>()
        || plugins.has_handlers::<EntityTeleportEvent>()
        || plugins.has_handlers::<EntityDamageEvent>()
        || plugins.has_handlers::<EntityDamageByEntityEvent>()
        || plugins.has_handlers::<EntityDamageByBlockEvent>()
        || plugins.has_handlers::<EntityDeathEvent>()
        || plugins.has_handlers::<PlayerDeathEvent>()
        || plugins.has_handlers::<EntityResurrectEvent>()
        || plugins.has_handlers::<ExplosionPrimeEvent>()
        || plugins.has_handlers::<BlockExplodeEvent>()
        || plugins.has_handlers::<EntityExplodeEvent>()
        || plugins.has_handlers::<FireworkExplodeEvent>()
        || plugins.has_handlers::<EntityBreedEvent>()
        || plugins.has_handlers::<PigZombieAngerEvent>()
        || plugins.has_handlers::<EntityToggleSitEvent>()
        || plugins.has_handlers::<EntityBlockFormEvent>()
        || plugins.has_handlers::<EntityChangeBlockEvent>()
        || plugins.has_handlers::<StriderTemperatureChangeEvent>()
        || plugins.has_handlers::<EntitySpawnEvent>()
        || plugins.has_handlers::<EntityMountEvent>()
        || plugins.has_handlers::<EntityDismountEvent>()
        || plugins.has_handlers::<VehicleEnterEvent>()
        || plugins.has_handlers::<VehicleExitEvent>()
        || plugins.has_handlers::<VehicleUpdateEvent>()
        || plugins.has_handlers::<EntityPoseChangeEvent>()
        || plugins.has_handlers::<GenericGameEvent>()
        || plugins.has_handlers::<PacketSentEvent>()
        || plugins.has_handlers::<VehicleDamageEvent>()
}

pub(in crate::world) fn plugins_observe_passive_block_writes(plugins: &PluginManager) -> bool {
    plugins.has_handlers::<BlockPhysicsEvent>()
}

/// Block effects another entity can trigger, and any notifications around the owner.
pub struct PassiveBlockWrites {
    pub blocks: BoundingBox,
    pub notification_radius: f64,
}

/// Bounds the space an entity can occupy and the state it can read or change
/// during one tick. Links also cover interactions outside these bounds.
#[derive(Clone, Debug)]
pub struct TickReach {
    /// Space it can occupy during the tick.
    pub body: BoundingBox,
    /// Touches entities whose body overlaps this.
    pub entities: BoundingBox,
    /// Touches players whose body overlaps this.
    pub players: BoundingBox,
    pub block_reads: BoundingBox,
    pub block_writes: Option<BoundingBox>,
    /// Can act anywhere in the world.
    pub global: bool,
    /// Entities and players touched at any distance.
    pub links: Vec<i32>,
}

impl TickReach {
    /// Anything within `radius` of the box.
    #[must_use]
    pub fn conservative(bounding_box: &BoundingBox, radius: f64, links: Vec<i32>) -> Self {
        let body = bounding_box.expand(radius, radius, radius);
        let block_writes = body.expand(BLOCK_UPDATE_REACH, BLOCK_UPDATE_REACH, BLOCK_UPDATE_REACH);
        Self {
            body,
            entities: body,
            players: body,
            block_reads: block_writes,
            block_writes: Some(block_writes),
            global: false,
            links,
        }
    }
}

/// Describes the movement and interactions an entity's own tick code can cause.
///
/// Distances are relative to the entity's body. The planner adds motion
/// from other entities before checking which interactions can overlap.
#[derive(Clone, Debug)]
pub struct AuditedReach {
    pub bounding_box: BoundingBox,
    /// Horizontal and vertical distance it can move by itself.
    pub motion: (f64, f64),
    pub entities: f64,
    pub players: f64,
    pub block_reads: f64,
    /// Area where block changes make it recompute its path.
    pub route: Option<BoundingBox>,
    pub changes_blocks: bool,
    pub global: bool,
    pub links: Vec<i32>,
}

impl AuditedReach {
    /// Flags blocks it can touch that change or teleport on contact.
    pub fn scan_contact_blocks(&mut self, world: &World) {
        let area = self
            .bounding_box
            .expand(
                self.motion.0 + SCAN_SLACK,
                self.motion.1 + SCAN_SLACK,
                self.motion.0 + SCAN_SLACK,
            )
            // Blocks stepped and landed on.
            .expand_towards(0.0, -1.0, 0.0);
        let blocks = (|| {
            let x = cells_of(area.min.x, area.max.x, 1.0)?;
            let y = cells_of(area.min.y, area.max.y, 1.0)?;
            let z = cells_of(area.min.z, area.max.z, 1.0)?;
            cell_count(&x)?
                .checked_mul(cell_count(&y)?)?
                .checked_mul(cell_count(&z)?)
        })();
        if blocks.is_none_or(|blocks| blocks > MAX_CONTACT_BLOCKS) {
            self.global = true;
            return;
        }
        let (min, max) = (area.min_block_pos().0, area.max_block_pos().0);
        for x in get_section_cord(min.x)..=get_section_cord(max.x) {
            for z in get_section_cord(min.z)..=get_section_cord(max.z) {
                for y in get_section_cord(min.y.max(world.get_bottom_y()))
                    ..=get_section_cord(max.y.min(world.get_top_y()))
                {
                    if !contact_section_may_change_blocks(world, x, y, z) {
                        continue;
                    }
                    let start = Vector3::new(x, y, z) * CHUNK_WIDTH as i32;
                    let end = start.add_raw(
                        CHUNK_WIDTH as i32 - 1,
                        CHUNK_WIDTH as i32 - 1,
                        CHUNK_WIDTH as i32 - 1,
                    );
                    for x in min.x.max(start.x)..=max.x.min(end.x) {
                        for y in min.y.max(start.y)..=max.y.min(end.y) {
                            for z in min.z.max(start.z)..=max.z.min(end.z) {
                                let block = world.get_block(&BlockPos::new(x, y, z));
                                // Shrieker warnings can affect players beyond block-update reach.
                                if block.id == Block::END_GATEWAY.id
                                    || block.id == Block::SCULK_SHRIEKER.id
                                {
                                    self.global = true;
                                } else if changes_on_contact(block) {
                                    self.changes_blocks = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Blocks whose contact, step or landing callbacks change blocks or change dimension.
// TODO: a touched tripwire updates hooks about 40 blocks along the wire, past the
// `BLOCK_UPDATE_REACH` that the writer's reach adds.
fn changes_on_contact(block: &Block) -> bool {
    block.has_built_in_tag(&tag::Block::MINECRAFT_PRESSURE_PLATES)
        || [
            &Block::DETECTOR_RAIL,
            &Block::TRIPWIRE,
            &Block::REDSTONE_ORE,
            &Block::DEEPSLATE_REDSTONE_ORE,
            &Block::BIG_DRIPLEAF,
            &Block::TURTLE_EGG,
            &Block::POWDER_SNOW,
            &Block::SCULK_SHRIEKER,
            &Block::SCULK_SENSOR,
            &Block::CALIBRATED_SCULK_SENSOR,
            &Block::LILY_PAD,
            &Block::WATER_CAULDRON,
            &Block::POWDER_SNOW_CAULDRON,
            &Block::FARMLAND,
            &Block::NETHER_PORTAL,
            &Block::END_PORTAL,
        ]
        .iter()
        .any(|candidate| candidate.id == block.id)
}

/// Describes an entity's reach before the planner accounts for other turns.
///
/// Use [`Self::of`] to ask the entity for its own bounds. If it cannot provide
/// them, the planner estimates a wider area from its movement and attributes.
pub enum EntityReach {
    Audited(AuditedReach),
    Conservative(TickReach),
    LeashedMob {
        reach: TickReach,
        world: Arc<World>,
    },
    PickupVehicle {
        reach: TickReach,
        boat_start: Option<BoundingBox>,
        world: Arc<World>,
    },
}

pub(in crate::world) fn boat_may_pick_up_ticking_mob(
    tickable: &[&Arc<dyn EntityBase>],
    nodes: &[(i32, TickReach)],
) -> Option<bool> {
    let mut boats = tickable
        .iter()
        .enumerate()
        .filter_map(|(index, entity)| {
            entity
                .cast_any()
                .downcast_ref::<BoatEntity>()
                .filter(|boat| boat.has_space_without_a_driver())
                .map(|_| index)
        })
        .peekable();
    if boats.peek().is_none() {
        return Some(false);
    }

    let mut budget = PlanningBudget::default();
    budget.spend(tickable.len())?;
    let mut riders = Grid::default();
    for (entity, (_, reach)) in tickable.iter().zip(nodes) {
        if entity.get_living_entity().is_some()
            && entity.get_player().is_none()
            && !entity
                .get_entity()
                .entity_type
                .has_tag(&tag::EntityType::MINECRAFT_CANNOT_BE_PUSHED_ONTO_BOATS)
        {
            riders.insert(riders.boxes.len(), reach.body, &mut budget)?;
        }
    }
    let mut query = Query::new(riders.boxes.len());
    for boat in boats {
        // The hull reach includes the pickup margin, and the rider may move or resize
        // during its own earlier turn. Use the predicted bodies for both participants.
        let mut overlaps = false;
        riders.for_each_overlapping(&mut query, &nodes[boat].1.body, &mut budget, |_| {
            overlaps = true;
        })?;
        if overlaps {
            return Some(true);
        }
    }
    Some(false)
}

fn is_pickup_vehicle(entity: &Entity) -> bool {
    entity.entity_type.boat.is_some() || entity.entity_type == &EntityType::MINECART
}

// Include dormant entities, which have no tick report. Build each side of the
// leash/pickup check at most once and charge both scans and queries to the plan.
fn check_pickup_overlap(
    index: &mut Option<(Grid, Query)>,
    world: &World,
    matches: fn(&Entity) -> bool,
    area: &BoundingBox,
    budget: &mut PlanningBudget,
) -> Option<()> {
    if index.is_none() {
        let entities = world.entities.load();
        budget.spend(entities.len())?;
        let mut grid = Grid::default();
        for candidate in entities.iter() {
            let entity = candidate.get_entity();
            if matches(entity) {
                grid.insert(grid.boxes.len(), entity.bounding_box.load(), budget)?;
            }
        }
        let query = Query::new(grid.boxes.len());
        *index = Some((grid, query));
    }
    let (grid, query) = index.as_mut()?;
    let mut found = false;
    grid.for_each_overlapping(query, area, budget, |_| found = true)?;
    (!found).then_some(())
}

fn include_vehicle_block_reach(reach: &mut TickReach, base: &Entity, bounds: BoundingBox) {
    // Historical movement can visit blocks no longer near the vehicle's body.
    let contact = bounds.expand_all(base.vehicle_block_effect_reach());
    reach.block_reads = union(&reach.block_reads, &contact);
    if base.world.load().is_raining() {
        // Rain checks the motion-blocking height of the whole column.
        reach.block_reads.min.y = f64::NEG_INFINITY;
        reach.block_reads.max.y = f64::INFINITY;
    }
    reach.block_writes =
        Some(union(&reach.body, &contact).expand_all(BLOCK_UPDATE_REACH + TRIPWIRE_REACH));
}

fn vehicle_contact_bounds(base: &Entity, body: &BoundingBox) -> BoundingBox {
    let history = base
        .bounding_box
        .load()
        .expand_all(base.vehicle_block_effect_reach());
    union(body, &history)
}

fn vehicle_event_area(body: &BoundingBox) -> BoundingBox {
    let radius = [
        GameEvent::BlockChange,
        GameEvent::EntityMount,
        GameEvent::EntityDismount,
        GameEvent::Splash,
        GameEvent::Step,
        GameEvent::Bounce,
    ]
    .into_iter()
    .map(GameEvent::notification_radius)
    .max()
    .unwrap_or_default();
    union(
        &crate::world::game_event::notified_area(body.min, radius),
        &crate::world::game_event::notified_area(body.max, radius),
    )
}

/// Link nearby loaded listeners and tickable listeners that can move into range.
pub(crate) fn include_vehicle_event_listeners<'a>(
    reaches: &mut [TickReach],
    ticking: impl Iterator<Item = &'a dyn EntityBase>,
    world: &World,
    loaded: &Arc<super::entity_index::Registry>,
) -> Option<()> {
    let is_listener = |entity: &dyn EntityBase| {
        entity
            .get_mob()
            .is_some_and(crate::entity::mob::has_game_event_listener)
    };
    let mut listeners = FxHashMap::default();
    let mut vehicles = Vec::new();
    for (index, (reach, entity)) in reaches.iter().zip(ticking).enumerate() {
        if is_listener(entity) {
            let base = entity.get_entity();
            listeners.insert(
                base.entity_id,
                union(&base.bounding_box.load(), &reach.body),
            );
        }
        if entity.vehicle_contact_tick_reach().is_some() {
            vehicles.push((index, entity.get_entity()));
        }
    }
    if vehicles.is_empty() {
        return Some(());
    }

    let mut budget = PlanningBudget::default();
    world
        .entity_index
        .try_for_each_listener_bounds(loaded, |id, bounds| {
            budget.spend(1)?;
            listeners.entry(id).or_insert(bounds);
            Some(())
        })?;
    let mut ids = Vec::with_capacity(listeners.len());
    let mut grid = Grid::default();
    for (id, bounds) in listeners {
        grid.insert(ids.len(), bounds, &mut budget)?;
        ids.push(id);
    }
    let mut query = Query::new(ids.len());
    for (vehicle, base) in vehicles {
        let reach = &mut reaches[vehicle];
        let area = vehicle_event_area(&vehicle_contact_bounds(base, &reach.body));
        grid.for_each_overlapping(&mut query, &area, &mut budget, |index| {
            reach.links.push(ids[index]);
        })?;
    }
    Some(())
}

#[derive(Clone, Copy)]
pub(crate) enum BlockWriteCheck {
    Unconditional,
    /// Contact callbacks anywhere in the reach body.
    Contact,
    VehicleContact {
        bounds: BoundingBox,
        can_prune: bool,
    },
}

impl EntityReach {
    /// Estimates which areas a regional turn can touch from its current state.
    ///
    /// When a worker checks the entity just before its turn, earlier pushes
    /// are already part of its velocity. Island planning happens in advance,
    /// so [`resolve`] has to account for those pushes separately.
    pub(in crate::world) fn regional(self, config: &EntityIslandsConfig) -> Option<TickReach> {
        let reach = match self {
            Self::Audited(report) => finish(report, config.knockback_reach.max(PUSH_SLACK)),
            Self::Conservative(reach) => reach,
            // Pickup can change the leash holder and passenger tree outside the
            // initial region. Only the full island planner checks those links.
            Self::PickupVehicle { .. } | Self::LeashedMob { .. } => return None,
        };
        (!reach.global).then_some(reach)
    }

    #[must_use]
    pub(crate) fn block_write_check(&self, entity: &dyn EntityBase) -> BlockWriteCheck {
        match self {
            Self::Audited(audited) if !audited.changes_blocks => BlockWriteCheck::Contact,
            Self::Conservative(reach) | Self::PickupVehicle { reach, .. }
                if entity.vehicle_contact_tick_reach().is_some() && !reach.global =>
            {
                let base = entity.get_entity();
                BlockWriteCheck::VehicleContact {
                    bounds: vehicle_contact_bounds(base, &reach.body),
                    // Cart variant ticks can depend on writes beyond movement contacts.
                    can_prune: !entity.cast_any().is::<AbstractMinecart>()
                        || [EntityType::MINECART, EntityType::CHEST_MINECART]
                            .contains(base.entity_type),
                }
            }
            _ => BlockWriteCheck::Unconditional,
        }
    }

    #[must_use]
    pub fn of(entity: &dyn EntityBase, config: &EntityIslandsConfig) -> Self {
        let grows_up = entity
            .get_mob()
            .and_then(|mob| mob.as_ageable())
            .is_some_and(|ageable| ageable.get_age() == -1 && ageable.can_age_up());
        if !grows_up && let Some(reach) = entity.audited_reach() {
            return Self::Audited(reach);
        }
        let base = entity.get_entity();
        let boat = entity.cast_any().downcast_ref::<BoatEntity>();
        let minecart = entity.cast_any().downcast_ref::<AbstractMinecart>();
        let vehicle_contact_reach = entity.vehicle_contact_tick_reach();
        let speed = base.velocity.load().length();
        // Cart track traversal and horizontal speed are bounded even after a push.
        let movement = minecart.map_or_else(
            || speed + vehicle_contact_reach.unwrap_or(0.0),
            |cart| speed.max(cart.max_tick_travel()),
        ) + entity
            .get_mob()
            .map_or(0.0, crate::entity::mob::Mob::additional_tick_movement);
        let margin = config.unaudited_reach.max(
            minecart
                .and_then(AbstractMinecart::explosion_reach)
                .unwrap_or(0.0),
        );
        let radius = movement
            + margin
            + entity.get_living_entity().map_or(0.0, |living| {
                living
                    .get_attribute_value(&Attributes::FOLLOW_RANGE)
                    .max(0.0)
            });
        let bounds = base.bounding_box.load();
        let bounding_box = bounds;
        let vertical = boat.map_or(0.0, BoatEntity::additional_vertical_tick_movement);
        let mut reach =
            TickReach::conservative(&bounds.expand(0.0, vertical, 0.0), radius, links_of(entity));
        if vehicle_contact_reach.is_some() {
            include_vehicle_block_reach(&mut reach, base, bounds);
        }
        if base.entity_type.boat.is_some() {
            reach.global |= base.has_vehicle();
        }
        // Growth can dismount a mob, including one picked up before its turn this tick.
        let leashed_mob = base.has_leash_data() && entity.get_mob().is_some();
        reach.global |= grows_up || (leashed_mob && base.has_vehicle());
        if let Some(mob) = entity.get_mob() {
            let player_radius = radius.max(mob.player_tick_range() + movement);
            reach.players = bounding_box.expand(player_radius, player_radius, player_radius);
            let block_radius = mob.conservative_block_read_radius() + movement;
            if block_radius > radius + BLOCK_UPDATE_REACH {
                reach.block_reads = bounding_box.expand(block_radius, block_radius, block_radius);
            }
        }
        // Wind charges can hit after gateway contact, and their impacts can trigger remote
        // damage effects such as death protection teleports. TNT can exceed the configured
        // margins through its blast power and chained block updates.
        reach.global |= entity.cast_any().is::<WindChargeEntity>()
            || entity
                .get_mob()
                .is_some_and(crate::entity::mob::Mob::has_global_tick_reach)
            || entity
                .cast_any()
                .downcast_ref::<TNTEntity>()
                .is_some_and(TNTEntity::is_about_to_explode)
            || minecart.is_some_and(AbstractMinecart::may_explode_next_tick)
            || entity.vehicle_requires_serial_tick()
            || (base.uses_vehicle_collisions()
                && base.world.load().server.upgrade().is_some_and(|server| {
                    let plugins = &server.plugin_manager;
                    plugins.has_handlers::<VehicleUpdateEvent>()
                        || (boat.is_some() && plugins.has_handlers::<VehicleMoveEvent>())
                        || plugins.has_handlers::<crate::plugin::api::events::entity::entity_combust::EntityCombustEvent>()
                        || plugins.has_handlers::<PacketSentEvent>()
                        || plugins.has_handlers::<crate::plugin::api::events::world::generic_game::GenericGameEvent>()
                        || plugins.has_handlers::<ItemSpawnEvent>()
                        || plugins.has_handlers::<crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent>()
                        || plugins.has_handlers::<crate::plugin::api::events::entity::entity_portal::EntityPortalEvent>()
                        || plugins.has_handlers::<crate::plugin::api::events::vehicle::vehicle_damage::VehicleDamageEvent>()
                        || plugins.has_handlers::<crate::plugin::api::events::vehicle::vehicle_destroy::VehicleDestroyEvent>()
                        || (base.has_passengers()
                            && (plugins.has_handlers::<EntityDismountEvent>()
                                || plugins.has_handlers::<VehicleExitEvent>()
                                || plugins.has_handlers::<EntityPoseChangeEvent>()))
                }));
        if is_pickup_vehicle(base) {
            Self::PickupVehicle {
                reach,
                boat_start: boat.map(|_| bounds),
                world: base.world.load_full(),
            }
        } else if leashed_mob {
            Self::LeashedMob {
                reach,
                world: base.world.load_full(),
            }
        } else {
            Self::Conservative(reach)
        }
    }
}

/// Vehicle, passengers, leash holder, owner, target and recent attackers.
#[must_use]
pub fn links_of(entity: &dyn EntityBase) -> Vec<i32> {
    let base = entity.get_entity();
    let mut links: Vec<i32> = base
        .passengers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(|passenger| passenger.get_entity().entity_id)
        .collect();
    for other in [base.get_vehicle(), base.get_leash_holder()]
        .into_iter()
        .flatten()
    {
        links.push(other.get_entity().entity_id);
    }
    if let Some(DelayedLeash::Entity(uuid)) = *base
        .delayed_leash
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        let world = base.world.load();
        links.extend(
            world
                .get_entity_by_uuid(uuid)
                .map(|holder| holder.get_entity().entity_id)
                .or_else(|| {
                    world
                        .get_player_by_uuid(uuid)
                        .map(|player| player.entity_id())
                }),
        );
    }
    if let Some(owner) = entity.get_owner_entity() {
        links.push(owner.get_entity().entity_id);
    }
    if let Some(fish) = entity.get_mob().and_then(|mob| mob.as_schooling_fish())
        && let Some(leader) = fish.leader()
    {
        links.push(leader.get_entity().entity_id);
    }
    if let Some(bullet) = entity
        .cast_any()
        .downcast_ref::<crate::entity::projectile::shulker_bullet::ShulkerBulletEntity>(
    ) && let Some(target) = bullet.target()
    {
        links.push(target.get_entity().entity_id);
    }
    if let Some(hook) = entity
        .cast_any()
        .downcast_ref::<crate::entity::projectile::fishing_bobber::FishingBobberEntity>(
    ) && let Some(hooked_id) = hook.hooked_id()
    {
        links.push(hooked_id);
    }
    if let Some(mob) = entity.get_mob() {
        links.extend(mob.tick_links());
        if let Some(target) = mob.get_mob_entity().get_target() {
            links.push(target.get_entity().entity_id);
        }
    }
    if let Some(living) = entity.get_living_entity() {
        // Kill credit on death.
        links.extend(living.player_kill_credit_id());
        links.extend(living.get_last_hurt_by_mob_id().filter(|id| *id != 0));
    }
    links
}

/// One worker can use the same grids to resolve movement, check block changes
/// and form islands. Only the resulting reaches and islands leave the worker.
#[derive(Default)]
struct PlanningBuffers {
    primary: Grid,
    secondary: Grid,
    query: Query,
    sets: DisjointSets,
    slots: FxHashMap<i32, usize>,
    indices: Vec<usize>,
    writers: Vec<usize>,
    active: Vec<bool>,
    pending: VecDeque<usize>,
    sections: FxHashMap<(i32, i32, i32), ContactEffects>,
}

// A large farm can briefly fill the planning budget. Don't retain that much
// storage on every worker once the farm is unloaded.
const MAX_RETAINED_ENTRIES: usize = 4096;

impl PlanningBuffers {
    fn with<T>(plan: impl FnOnce(&mut Self) -> T) -> T {
        thread_local! {
            static BUFFERS: std::cell::Cell<Option<Box<PlanningBuffers>>> = const { std::cell::Cell::new(None) };
        }

        // A nested plan on the same worker gets its own buffers.
        let mut buffers = BUFFERS.take().unwrap_or_default();
        let result = plan(&mut buffers);
        if buffers.clear() {
            BUFFERS.set(Some(buffers));
        }
        result
    }

    fn clear(&mut self) -> bool {
        if self.sets.parent.capacity() > MAX_RETAINED_ENTRIES
            || self.slots.capacity() > MAX_RETAINED_ENTRIES
            || self.indices.capacity() > MAX_RETAINED_ENTRIES
            || self.writers.capacity() > MAX_RETAINED_ENTRIES
            || self.active.capacity() > MAX_RETAINED_ENTRIES
            || self.pending.capacity() > MAX_RETAINED_ENTRIES
            || self.sections.capacity() > MAX_RETAINED_ENTRIES
            || self.query.stamps.capacity() > MAX_RETAINED_ENTRIES
            || !self.primary.clear()
            || !self.secondary.clear()
        {
            return false;
        }
        self.sets.parent.clear();
        self.slots.clear();
        self.indices.clear();
        self.writers.clear();
        self.active.clear();
        self.pending.clear();
        self.sections.clear();
        self.query.stamps.clear();
        self.query.current = 0;
        true
    }
}

/// Computes the area each entity can reach during its turn.
///
/// Supply reports in tick order. An earlier entity can push one that has
/// yet to move. An unaudited entity within range also adds a margin for
/// knockback. Returns `None` if the list needs to tick in order or the
/// planner exceeds its limit on the number of checks.
#[must_use]
pub fn resolve(reports: Vec<EntityReach>, config: &EntityIslandsConfig) -> Option<Vec<TickReach>> {
    if reports.iter().any(|report| match report {
        EntityReach::Audited(reach) => reach.global,
        EntityReach::Conservative(reach)
        | EntityReach::LeashedMob { reach, .. }
        | EntityReach::PickupVehicle { reach, .. } => reach.global,
    }) {
        return None;
    }
    let mut budget = PlanningBudget::default();
    budget.spend(reports.len())?;
    PlanningBuffers::with(|buffers| resolve_motion(reports, config, buffers, budget))
}

fn resolve_motion(
    mut reports: Vec<EntityReach>,
    config: &EntityIslandsConfig,
    buffers: &mut PlanningBuffers,
    mut budget: PlanningBudget,
) -> Option<Vec<TickReach>> {
    let pushers = &mut buffers.primary;
    let threats = &mut buffers.secondary;
    let query = &mut buffers.query;
    let mut leashes = None;
    let mut vehicles = None;
    let mut hull_query = Query::new(reports.len());
    for report in &mut reports {
        let reach = match report {
            EntityReach::Audited(_) => continue,
            EntityReach::Conservative(reach) => reach,
            EntityReach::LeashedMob { reach, world } => {
                let area = reach.body.expand(PICKUP_RANGE, 0.0, PICKUP_RANGE);
                check_pickup_overlap(&mut vehicles, world, is_pickup_vehicle, &area, &mut budget)?;
                reach
            }
            EntityReach::PickupVehicle {
                reach,
                boat_start,
                world,
            } => {
                if let Some(start) = boat_start {
                    let mut count = 0;
                    // Earlier fast rideable carts can push a boat too. The threat
                    // grid includes their contact range and earlier expanded hulls.
                    threats.for_each_overlapping(&mut hull_query, start, &mut budget, |_| {
                        count += 1;
                    })?;
                    if count > 0 {
                        let distance = PUSH_SPEED * f64::from(count);
                        let grow = |bounds: BoundingBox| bounds.expand(distance, 0.0, distance);
                        reach.body = grow(reach.body);
                        reach.entities = grow(reach.entities);
                        reach.players = grow(reach.players);
                        reach.block_reads = grow(reach.block_reads);
                        reach.block_writes = reach.block_writes.map(grow);
                    }
                }
                let area = boat_start.as_ref().map_or(reach.body, |start| {
                    union(&reach.body, &start.expand(PICKUP_RANGE, 0.0, PICKUP_RANGE))
                });
                check_pickup_overlap(
                    &mut leashes,
                    world,
                    Entity::has_leash_data,
                    &area,
                    &mut budget,
                )?;
                reach
            }
        };
        pushers.insert(pushers.boxes.len(), reach.body, &mut budget)?;
        threats.insert(threats.boxes.len(), reach.entities, &mut budget)?;
    }
    query.stamps.resize(reports.len(), 0);
    let mut reaches = Vec::with_capacity(reports.len());
    for report in reports {
        match report {
            EntityReach::Conservative(reach)
            | EntityReach::LeashedMob { reach, .. }
            | EntityReach::PickupVehicle { reach, .. } => {
                reaches.push(reach);
            }
            EntityReach::Audited(audited) => {
                let mut count = 0;
                pushers.for_each_overlapping(query, &audited.bounding_box, &mut budget, |_| {
                    count += 1;
                })?;
                let pushes = PUSH_SPEED * count as f64;
                let probe = grown_body(&audited, pushes + config.knockback_reach.max(PUSH_SLACK));
                let mut threatened = false;
                threats.for_each_overlapping(query, &probe, &mut budget, |_| threatened = true)?;
                let extra = pushes
                    + if threatened {
                        config.knockback_reach
                    } else {
                        0.0
                    };
                let reach = finish(audited, extra);
                // Travel precedes pushing. Later audited turns can only change this body's
                // velocity for the next tick, so they do not grow its current movement bound.
                pushers.insert(pushers.boxes.len(), reach.body, &mut budget)?;
                reaches.push(reach);
            }
        }
    }
    Some(reaches)
}

fn observes_vehicle_contact_writes(plugins: &PluginManager) -> bool {
    plugins.has_handlers::<BlockBreakEvent>()
        || plugins.has_handlers::<BlockDestroyEvent>()
        || plugins.has_handlers::<BlockDropItemEvent>()
        || plugins.has_handlers::<BlockPhysicsEvent>()
        || plugins.has_handlers::<BlockRedstoneEvent>()
        || plugins.has_handlers::<CauldronLevelChangeEvent>()
}

/// Removes contact-write fallbacks that no writer can make necessary.
pub(crate) fn prune_block_writes(
    world: &World,
    reaches: &mut [TickReach],
    checks: &[BlockWriteCheck],
    passive_writes: &[(i32, PassiveBlockWrites)],
) -> Option<()> {
    if reaches.iter().any(|reach| reach.global) {
        return Some(());
    }
    let mut budget = PlanningBudget::default();
    budget.spend(reaches.len())?;
    PlanningBuffers::with(|buffers| {
        prune_contacts(world, reaches, checks, passive_writes, buffers, budget)
    })
}

fn prune_contacts(
    world: &World,
    reaches: &mut [TickReach],
    checks: &[BlockWriteCheck],
    passive_writes: &[(i32, PassiveBlockWrites)],
    buffers: &mut PlanningBuffers,
    mut budget: PlanningBudget,
) -> Option<()> {
    let candidates = &mut buffers.indices;
    let contacts = &mut buffers.primary;
    let query = &mut buffers.query;
    let active = &mut buffers.active;
    active.extend(reaches.iter().map(|reach| reach.block_writes.is_some()));
    let observes_contact_writes = world
        .server
        .upgrade()
        .is_some_and(|server| observes_vehicle_contact_writes(&server.plugin_manager));
    for (slot, reach) in reaches.iter_mut().enumerate() {
        if !active[slot] {
            continue;
        }
        let (area, vehicle, can_prune) = match checks[slot] {
            BlockWriteCheck::Unconditional => continue,
            BlockWriteCheck::Contact => (reach.body, false, true),
            BlockWriteCheck::VehicleContact { bounds, can_prune } => {
                (union(&bounds, &reach.body), true, can_prune)
            }
        };
        let area = area.expand_towards(0.0, -1.0, 0.0);
        let contact = BoundingBox::new(
            area.min_block_pos().0.to_f64(),
            area.max_block_pos().0.to_f64() + Vector3::new(1.0, 1.0, 1.0),
        );
        let effects = contact_effects(world, &contact, &mut buffers.sections);
        if vehicle
            && (effects == ContactEffects::Global
                || (observes_contact_writes && effects == ContactEffects::Local))
        {
            reach.global = true;
            return Some(());
        }
        if !can_prune || effects != ContactEffects::None {
            continue;
        }
        active[slot] = false;
        contacts.insert(candidates.len(), contact, &mut budget)?;
        candidates.push(slot);
    }
    if candidates.is_empty() {
        return Some(());
    }
    let pending = &mut buffers.pending;
    pending.extend(
        active
            .iter()
            .enumerate()
            .filter_map(|(slot, active)| active.then_some(slot)),
    );
    query.stamps.resize(candidates.len(), 0);
    for (_, writes) in passive_writes {
        contacts.for_each_overlapping(query, &writes.blocks, &mut budget, |candidate| {
            let slot = candidates[candidate];
            if !active[slot] {
                active[slot] = true;
                pending.push_back(slot);
            }
        })?;
    }
    while let Some(slot) = pending.pop_front() {
        let Some(writes) = reaches[slot].block_writes else {
            continue;
        };
        contacts.for_each_overlapping(query, &writes, &mut budget, |candidate| {
            let slot = candidates[candidate];
            if !active[slot] {
                active[slot] = true;
                pending.push_back(slot);
            }
        })?;
    }
    for &slot in candidates.iter() {
        if !active[slot] {
            reaches[slot].block_writes = None;
        } else if observes_contact_writes
            && matches!(checks[slot], BlockWriteCheck::VehicleContact { .. })
        {
            // Another writer can make a contact block active before the vehicle ticks.
            reaches[slot].global = true;
        }
    }
    Some(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ContactEffects {
    None,
    Local,
    Global,
}

fn contact_effects(
    world: &World,
    contact: &BoundingBox,
    sections: &mut FxHashMap<(i32, i32, i32), ContactEffects>,
) -> ContactEffects {
    if [
        contact.min.x,
        contact.min.y,
        contact.min.z,
        contact.max.x,
        contact.max.y,
        contact.max.z,
    ]
    .iter()
    .any(|value| !value.is_finite())
    {
        return ContactEffects::Global;
    }
    let bottom = world.dimension.min_y;
    let top = bottom + world.dimension.height;
    let min_y = (contact.min.y as i32).max(bottom);
    let max_y = ((contact.max.y - 1.0) as i32).min(top - 1);
    if min_y > max_y {
        return ContactEffects::None;
    }
    let min = [
        get_section_cord(contact.min.x as i32),
        get_section_cord(min_y),
        get_section_cord(contact.min.z as i32),
    ];
    let max = [
        get_section_cord((contact.max.x - 1.0) as i32),
        get_section_cord(max_y),
        get_section_cord((contact.max.z - 1.0) as i32),
    ];
    let volume = (0..3).fold(1i64, |volume, axis| {
        volume.saturating_mul(i64::from(max[axis]) - i64::from(min[axis]) + 1)
    });
    if volume > MAX_CONTACT_SECTIONS {
        return ContactEffects::Global;
    }
    let mut effects = ContactEffects::None;
    for x in min[0]..=max[0] {
        for z in min[2]..=max[2] {
            for y in min[1]..=max[1] {
                let section = *sections
                    .entry((x, y, z))
                    .or_insert_with(|| contact_section_effects(world, x, y, z));
                effects = effects.max(section);
                if effects == ContactEffects::Global {
                    return effects;
                }
            }
        }
    }
    effects
}

fn contact_section_may_change_blocks(world: &World, x: i32, y: i32, z: i32) -> bool {
    contact_section_effects(world, x, y, z) != ContactEffects::None
}

fn contact_section_effects(world: &World, x: i32, y: i32, z: i32) -> ContactEffects {
    world
        .level
        .read_chunk_sync(&Vector2::new(x, z), |chunk| {
            let blocks = chunk
                .section
                .block_sections
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let index = y - get_section_cord(chunk.section.min_y);
            let Some(palette) = usize::try_from(index)
                .ok()
                .and_then(|index| blocks.get(index))
            else {
                return ContactEffects::Local;
            };
            if palette.contains_matching(|state| {
                matches!(
                    Block::from_state_id(state).id,
                    pumpkin_data::BlockId::END_GATEWAY
                        | pumpkin_data::BlockId::NETHER_PORTAL
                        | pumpkin_data::BlockId::END_PORTAL
                )
            }) {
                ContactEffects::Global
            } else if palette
                .contains_matching(|state| changes_on_contact(Block::from_state_id(state)))
            {
                ContactEffects::Local
            } else {
                ContactEffects::None
            }
        })
        .unwrap_or(ContactEffects::Local)
}

fn grown_body(audited: &AuditedReach, extra: f64) -> BoundingBox {
    let (horizontal, vertical) = audited.motion;
    audited
        .bounding_box
        .expand(horizontal + extra, vertical + extra, horizontal + extra)
}

fn finish(audited: AuditedReach, extra: f64) -> TickReach {
    let body = grown_body(&audited, extra);
    let around = |distance: f64| body.expand(distance, distance, distance);
    // Player pickup range in `World::tick`.
    let players = body.expand(
        audited.players.max(1.0),
        audited.players.max(0.5),
        audited.players.max(1.0),
    );
    let changes_blocks = audited.changes_blocks || extra > SCAN_SLACK;
    let block_writes = changes_blocks.then(|| around(BLOCK_UPDATE_REACH));
    let mut block_reads = around(if changes_blocks {
        audited.block_reads.max(BLOCK_UPDATE_REACH)
    } else {
        audited.block_reads
    });
    if let Some(route) = audited.route {
        block_reads = union(&block_reads, &route);
    }
    // Searches follow water columns down to the bottom of the world.
    block_reads.min.y = f64::NEG_INFINITY;
    block_reads.max.y = f64::INFINITY;
    TickReach {
        body,
        entities: around(audited.entities),
        players,
        block_reads,
        block_writes,
        global: audited.global,
        links: audited.links,
    }
}

const fn union(a: &BoundingBox, b: &BoundingBox) -> BoundingBox {
    BoundingBox::new(
        pumpkin_util::math::vector3::Vector3::new(
            a.min.x.min(b.min.x),
            a.min.y.min(b.min.y),
            a.min.z.min(b.min.z),
        ),
        pumpkin_util::math::vector3::Vector3::new(
            a.max.x.max(b.max.x),
            a.max.y.max(b.max.y),
            a.max.z.max(b.max.z),
        ),
    )
}

/// Groups of turns that can run in parallel for one tick.
pub struct Islands {
    /// Node indices in list order.
    pub islands: Vec<Vec<usize>>,
    #[cfg(debug_assertions)]
    pub island_of: Arc<IslandMap>,
}

/// Island of each entity and player.
pub type IslandMap = FxHashMap<i32, usize>;

/// Splits the ticking entities in `nodes` into islands, preserving list order
/// within each island.
///
/// Players and idle entities can connect two groups, but only indices into
/// `nodes` appear in the result. A return value of `None` means the caller
/// must keep the original order for the entire list.
#[must_use]
pub fn partition(
    nodes: &[(i32, TickReach)],
    idle_entities: &[(i32, BoundingBox)],
    players: &[(i32, BoundingBox)],
) -> Option<Islands> {
    partition_with_passive_writes(nodes, idle_entities, players, &[])
}

pub(crate) fn partition_with_passive_writes(
    nodes: &[(i32, TickReach)],
    idle_entities: &[(i32, BoundingBox)],
    players: &[(i32, BoundingBox)],
    passive_writes: &[(i32, PassiveBlockWrites)],
) -> Option<Islands> {
    if nodes.iter().any(|(_, reach)| reach.global) {
        return None;
    }
    let mut budget = PlanningBudget::default();
    budget.spend(nodes.len())?;
    budget.spend(idle_entities.len())?;
    budget.spend(players.len())?;

    PlanningBuffers::with(|buffers| {
        join_entities(
            nodes,
            idle_entities,
            players,
            passive_writes,
            buffers,
            &mut budget,
        )?;
        if !buffers.writers.is_empty() || !passive_writes.is_empty() {
            join_block_writes(nodes, passive_writes, buffers, &mut budget)?;
        }
        Some(buffers.islands(nodes.len()))
    })
}

fn join_entities(
    nodes: &[(i32, TickReach)],
    idle_entities: &[(i32, BoundingBox)],
    players: &[(i32, BoundingBox)],
    passive_writes: &[(i32, PassiveBlockWrites)],
    buffers: &mut PlanningBuffers,
    budget: &mut PlanningBudget,
) -> Option<()> {
    let sets = &mut buffers.sets;
    let slots = &mut buffers.slots;
    let entity_grid = &mut buffers.primary;
    let query = &mut buffers.query;
    let first_player = nodes.len() + idle_entities.len();
    sets.parent.extend(0..first_player + players.len());

    // Spatial queries use slots directly. Only explicit links, passive writes
    // and the debug checks need a lookup by entity ID.
    let mut needs_ids = cfg!(debug_assertions) || !passive_writes.is_empty();
    for (slot, (_, reach)) in nodes.iter().enumerate() {
        entity_grid.insert(slot, reach.body, budget)?;
        needs_ids |= !reach.links.is_empty();
        if reach.block_writes.is_some() {
            buffers.writers.push(slot);
        }
    }
    for (offset, (_, body)) in idle_entities.iter().enumerate() {
        entity_grid.insert(nodes.len() + offset, *body, budget)?;
    }
    if needs_ids {
        slots.reserve(sets.len());
        let ids = nodes
            .iter()
            .map(|(id, _)| *id)
            .chain(idle_entities.iter().chain(players).map(|(id, _)| *id));
        slots.extend(ids.enumerate().map(|(slot, id)| (id, slot)));
    }

    query.stamps.resize(first_player, 0);
    for (slot, (_, reach)) in nodes.iter().enumerate() {
        entity_grid.union_overlapping(sets, query, slot, &reach.entities, budget)?;
        budget.spend(players.len())?;
        for (offset, (_, body)) in players.iter().enumerate() {
            if overlaps(&reach.players, body) {
                sets.union(slot, first_player + offset);
            }
        }
        budget.spend(reach.links.len())?;
        for link in &reach.links {
            let other = *slots.entry(*link).or_insert_with(|| sets.push());
            sets.union(slot, other);
        }
    }
    Some(())
}

fn join_block_writes(
    nodes: &[(i32, TickReach)],
    passive_writes: &[(i32, PassiveBlockWrites)],
    buffers: &mut PlanningBuffers,
    budget: &mut PlanningBudget,
) -> Option<()> {
    let entity_grid = &mut buffers.primary;
    let block_grid = &mut buffers.secondary;
    let query = &mut buffers.query;
    let sets = &mut buffers.sets;
    for (slot, (_, reach)) in nodes.iter().enumerate() {
        block_grid.insert(slot, reach.block_reads, budget)?;
    }
    for &slot in &buffers.writers {
        let writes = nodes[slot].1.block_writes.as_ref()?;
        block_grid.union_overlapping(sets, query, slot, writes, budget)?;
    }

    // Anyone who can hit the owner is already joined to its slot, even for an idle owner.
    let mut passive_grid = Grid::default();
    let mut owners = Vec::with_capacity(passive_writes.len());
    let mut passive_query = Query::new(passive_writes.len());
    for (id, writes) in passive_writes {
        let slot = *buffers.slots.get(id)?;
        block_grid.union_overlapping(sets, query, slot, &writes.blocks, budget)?;
        entity_grid.union_overlapping(sets, query, slot, &writes.blocks, budget)?;
        let notifications = entity_grid
            .boxes
            .get(slot)?
            .expand_all(writes.notification_radius);
        entity_grid.union_overlapping(sets, query, slot, &notifications, budget)?;
        passive_grid.for_each_overlapping(&mut passive_query, &writes.blocks, budget, |other| {
            sets.union(slot, owners[other]);
        })?;
        passive_grid.insert(owners.len(), writes.blocks, budget)?;
        owners.push(slot);
    }
    Some(())
}

impl PlanningBuffers {
    fn islands(&mut self, count: usize) -> Islands {
        // Union keeps the lowest slot as root. Every ticking member either
        // starts an island or follows a root we already visited in list order.
        let mut islands: Vec<Vec<usize>> = Vec::new();
        self.indices.reserve(count);
        for slot in 0..count {
            let root = self.sets.find(slot);
            let island = if root == slot {
                islands.push(vec![slot]);
                islands.len() - 1
            } else {
                let island = self.indices[root];
                islands[island].push(slot);
                island
            };
            self.indices.push(island);
        }
        #[cfg(debug_assertions)]
        let island_of = self
            .slots
            .iter()
            .filter_map(|(&id, &slot)| {
                self.indices
                    .get(self.sets.find(slot))
                    .map(|&island| (id, island))
            })
            .collect();
        Islands {
            islands,
            #[cfg(debug_assertions)]
            island_of: Arc::new(island_of),
        }
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static TICKING: std::cell::RefCell<Option<(i32, Arc<IslandMap>)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, debug_assertions))]
thread_local! {
    static OBSERVED_REACH: std::cell::RefCell<Option<Vec<i32>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(debug_assertions)]
static REPORTED_ESCAPES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Marks `entity_id` as ticking on this thread until [`leave`].
#[cfg(debug_assertions)]
pub fn enter(islands: &Islands, entity_id: i32) {
    TICKING.set(Some((entity_id, islands.island_of.clone())));
}

#[cfg(debug_assertions)]
pub fn leave() {
    TICKING.set(None);
}

/// Warns in debug builds when the ticking entity reaches `entity_id` in another island.
#[cfg_attr(
    not(debug_assertions),
    expect(
        clippy::missing_const_for_fn,
        reason = "The debug implementation accesses thread-local state"
    )
)]
pub fn check_reached(entity_id: i32) {
    #[cfg(debug_assertions)]
    {
        let escaped = TICKING.with_borrow(|ticking| {
            ticking.as_ref().and_then(|(ticking, island_of)| {
                let own = island_of.get(ticking)?;
                let other = island_of.get(&entity_id)?;
                (own != other).then_some(*ticking)
            })
        });
        #[cfg(test)]
        OBSERVED_REACH.with_borrow_mut(|reached| {
            if let Some(reached) = reached {
                reached.push(entity_id);
            }
        });
        if let Some(ticking) = escaped
            && REPORTED_ESCAPES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 20
        {
            tracing::warn!(
                "Entity {ticking} reached entity {entity_id} outside its tick island; its tick reach is too small"
            );
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = entity_id;
}

/// Touching faces count as overlapping.
fn overlaps(a: &BoundingBox, b: &BoundingBox) -> bool {
    a.min.x <= b.max.x
        && a.max.x >= b.min.x
        && a.min.y <= b.max.y
        && a.max.y >= b.min.y
        && a.min.z <= b.max.z
        && a.max.z >= b.min.z
}

fn cells_of(min: f64, max: f64, size: f64) -> Option<std::ops::RangeInclusive<i32>> {
    if !min.is_finite() || !max.is_finite() || min > max {
        return None;
    }
    Some(((min / size).floor() as i32)..=((max / size).floor() as i32))
}

fn cell_count(range: &std::ops::RangeInclusive<i32>) -> Option<usize> {
    usize::try_from(i64::from(*range.end()) - i64::from(*range.start()) + 1).ok()
}

// A lone entity can cover several columns. Store its slot in the cell
// until a second entity needs the same column.
enum CellMembers {
    One(usize),
    Many(Vec<usize>),
}

impl CellMembers {
    fn push(&mut self, slot: usize) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, slot]),
            Self::Many(members) => members.push(slot),
        }
    }

    const fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(slot) => std::slice::from_ref(slot),
            Self::Many(members) => members.as_slice(),
        }
    }
}

struct Cell {
    members: CellMembers,
    lowest_top: f64,
    highest_bottom: f64,
    /// Every member is already in one set.
    merged: bool,
}

/// Boxes bucketed by column. Slots are inserted in order from zero.
#[derive(Default)]
struct Grid {
    refined: bool,
    small_cells: FxHashMap<(i32, i32), Cell>,
    cells: FxHashMap<(i32, i32), Cell>,
    boxes: Vec<BoundingBox>,
}

impl Grid {
    fn clear(&mut self) -> bool {
        if self.cells.capacity() > MAX_RETAINED_ENTRIES
            || self.small_cells.capacity() > MAX_RETAINED_ENTRIES
            || self.boxes.capacity() > MAX_RETAINED_ENTRIES
        {
            return false;
        }
        self.refined = false;
        self.cells.clear();
        self.small_cells.clear();
        self.boxes.clear();
        true
    }

    fn insert(
        &mut self,
        slot: usize,
        area: BoundingBox,
        budget: &mut PlanningBudget,
    ) -> Option<()> {
        debug_assert_eq!(slot, self.boxes.len());
        self.insert_cells(slot, area, budget)?;
        self.boxes.push(area);
        if !self.refined
            && !self.cells.is_empty()
            && self.boxes.len() / MIN_COLUMN_DENSITY >= self.cells.len()
        {
            // Sparse grids retain the cheaper coarse-only query path.
            self.refined = true;
            self.cells.clear();
            for slot in 0..self.boxes.len() {
                self.insert_cells(slot, self.boxes[slot], budget)?;
            }
        }
        Some(())
    }

    fn insert_cells(
        &mut self,
        slot: usize,
        area: BoundingBox,
        budget: &mut PlanningBudget,
    ) -> Option<()> {
        let (cells, size) = if self.refined
            && area.max.x - area.min.x <= SMALL_CELL_SIZE
            && area.max.z - area.min.z <= SMALL_CELL_SIZE
        {
            (&mut self.small_cells, SMALL_CELL_SIZE)
        } else {
            (&mut self.cells, CELL_SIZE)
        };
        let [xs, zs] = budget.cells(&area, size)?;
        for x in xs {
            for z in zs.clone() {
                cells
                    .entry((x, z))
                    .and_modify(|cell| {
                        cell.members.push(slot);
                        cell.lowest_top = cell.lowest_top.min(area.max.y);
                        cell.highest_bottom = cell.highest_bottom.max(area.min.y);
                    })
                    .or_insert(Cell {
                        members: CellMembers::One(slot),
                        lowest_top: area.max.y,
                        highest_bottom: area.min.y,
                        merged: false,
                    });
            }
        }
        Some(())
    }

    fn for_each_overlapping(
        &self,
        query: &mut Query,
        area: &BoundingBox,
        budget: &mut PlanningBudget,
        mut visit: impl FnMut(usize),
    ) -> Option<()> {
        query.next();
        for (cells, size) in [
            (&self.small_cells, SMALL_CELL_SIZE),
            (&self.cells, CELL_SIZE),
        ] {
            if cells.is_empty() {
                continue;
            }
            let [xs, zs] = budget.cells(area, size)?;
            for x in xs {
                for z in zs.clone() {
                    if let Some(cell) = cells.get(&(x, z)) {
                        let members = cell.members.as_slice();
                        budget.spend(members.len())?;
                        for &member in members {
                            if query.visit(member) && overlaps(area, &self.boxes[member]) {
                                visit(member);
                            }
                        }
                    }
                }
            }
        }
        Some(())
    }

    fn union_overlapping(
        &mut self,
        sets: &mut DisjointSets,
        query: &mut Query,
        slot: usize,
        area: &BoundingBox,
        budget: &mut PlanningBudget,
    ) -> Option<()> {
        query.next();
        for (cells, size) in [
            (&mut self.small_cells, SMALL_CELL_SIZE),
            (&mut self.cells, CELL_SIZE),
        ] {
            if cells.is_empty() {
                continue;
            }
            let [xs, zs] = budget.cells(area, size)?;
            for x in xs {
                for z in zs.clone() {
                    let Some(cell) = cells.get_mut(&(x, z)) else {
                        continue;
                    };
                    let members = cell.members.as_slice();
                    let (min_x, min_z) = (f64::from(x) * size, f64::from(z) * size);
                    // `area` spans the column and every member's height, so all members overlap it.
                    let covered = area.min.x <= min_x
                        && area.max.x >= min_x + size
                        && area.min.z <= min_z
                        && area.max.z >= min_z + size
                        && area.min.y <= cell.lowest_top
                        && area.max.y >= cell.highest_bottom;
                    if covered {
                        if cell.merged {
                            budget.spend(1)?;
                            sets.union(slot, members[0]);
                        } else {
                            budget.spend(members.len())?;
                            for &member in members {
                                sets.union(slot, member);
                            }
                            cell.merged = true;
                        }
                        continue;
                    }
                    budget.spend(members.len())?;
                    for &member in members {
                        if query.visit(member) && overlaps(area, &self.boxes[member]) {
                            sets.union(slot, member);
                        }
                    }
                }
            }
        }
        Some(())
    }
}

/// Visits each member once per query.
#[derive(Default)]
struct Query {
    stamps: Vec<u32>,
    current: u32,
}

impl Query {
    pub(in crate::world) fn new(len: usize) -> Self {
        Self {
            stamps: vec![0; len],
            current: 0,
        }
    }

    const fn next(&mut self) {
        self.current += 1;
    }

    fn visit(&mut self, member: usize) -> bool {
        let stamp = &mut self.stamps[member];
        let first = *stamp != self.current;
        *stamp = self.current;
        first
    }
}

#[derive(Default)]
pub(in crate::world) struct DisjointSets {
    parent: Vec<usize>,
}

impl DisjointSets {
    pub(in crate::world) fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    const fn len(&self) -> usize {
        self.parent.len()
    }

    fn push(&mut self) -> usize {
        self.parent.push(self.parent.len());
        self.parent.len() - 1
    }

    pub(in crate::world) fn find(&mut self, mut index: usize) -> usize {
        while self.parent[index] != index {
            self.parent[index] = self.parent[self.parent[index]];
            index = self.parent[index];
        }
        index
    }

    pub(in crate::world) fn union(&mut self, a: usize, b: usize) {
        let a = self.find(a);
        let b = self.find(b);
        if a != b {
            // Keep the lower index as root so it does not depend on union order.
            self.parent[a.max(b)] = a.min(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Server;
    use crate::{
        entity::{Entity, ai::test_support, r#type::from_type},
        plugin::{EventPriority, EventRwHandler, api::events::Payload, player::PlayerChatEvent},
        world::BlockFlags,
    };
    use pumpkin_data::dimension::Dimension;
    use std::sync::{Arc, Mutex, PoisonError, atomic::Ordering::Relaxed};

    struct IgnoreEvent;
    impl<E: Payload> EventRwHandler<E> for IgnoreEvent {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            _event: &'a mut E,
        ) -> crate::plugin::BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    fn force_separated_chunk(world: &World, index: usize) -> Vector2<i32> {
        let chunk = Vector2::new(index as i32 * 32, 0);
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        world
            .forced_chunks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(chunk);
        chunk
    }

    struct ObserveChargeTick {
        entity: Entity,
        charge: Arc<dyn EntityBase>,
        tick: Mutex<Option<bool>>,
    }

    impl EntityBase for ObserveChargeTick {
        fn get_entity(&self) -> &Entity {
            &self.entity
        }

        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }

        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }

        fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
            let removed = self.charge.get_entity().is_removed();
            *self.tick.lock().unwrap_or_else(PoisonError::into_inner) = Some(removed);
        }
    }

    #[tokio::test]
    async fn wind_charge_impacts_preserve_world_tick_order()
    -> Result<(), Box<dyn std::error::Error>> {
        for kind in [&EntityType::WIND_CHARGE, &EntityType::BREEZE_WIND_CHARGE] {
            let folder = tempfile::tempdir()?;
            let server = test_support::server(&folder).await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            let plugins = &server.plugin_manager;
            plugins.register_blocking::<PlayerChatEvent, _>(
                Arc::new(IgnoreEvent),
                EventPriority::Normal,
                None,
            );
            assert!(!plugins_observe_entity_ticks(&server.plugin_manager));

            for index in 0..MIN_PARALLEL_ENTITIES {
                let chunk = force_separated_chunk(&world, index);
                world.add_entity_silent(from_type(
                    &EntityType::ARMOR_STAND,
                    Vector3::new(f64::from(chunk.x * 16) + 0.5, 100.0, 0.5),
                    &world,
                    uuid::Uuid::new_v4(),
                ));
            }
            world.tick(&server).await?;
            let (entity_count, ticks_until_probe) = {
                let schedule = world
                    .island_schedule
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                (schedule.entity_count, schedule.ticks_until_probe)
            };
            assert_eq!(entity_count, MIN_PARALLEL_ENTITIES);
            assert_eq!(ticks_until_probe, 0, "control tick should run in parallel");

            let owner = from_type(
                &EntityType::BREEZE,
                // Resolve the shooter without letting its tick influence the schedule.
                Vector3::new(-1023.5, 100.0, 0.5),
                &world,
                uuid::Uuid::new_v4(),
            );
            world.add_entity_silent(owner.clone());
            world.set_block_state(
                &BlockPos::new(5, 100, 2),
                Block::STONE.default_state.id,
                BlockFlags::UPDATE_KNOWN_SHAPE,
            );
            let charge = from_type(
                kind,
                Vector3::new(2.5, 100.6, 2.5),
                &world,
                uuid::Uuid::new_v4(),
            );
            charge
                .get_projectile_owner()
                .ok_or("expected a charge owner record")?
                .set_uuid(Some(owner.get_entity().entity_uuid));
            assert!(charge.get_owner_entity().is_some());
            charge
                .get_entity()
                .set_velocity(Vector3::new(3.0, 0.0, 0.0));
            world.add_entity_silent(charge.clone());
            let chunk = force_separated_chunk(&world, MIN_PARALLEL_ENTITIES);
            let observer = Arc::new(ObserveChargeTick {
                entity: Entity::new(
                    world.clone(),
                    Vector3::new(f64::from(chunk.x * 16) + 0.5, 100.0, 0.5),
                    &EntityType::ARMOR_STAND,
                ),
                charge: charge.clone(),
                tick: Mutex::new(None),
            });
            world.add_entity_silent(observer.clone());

            assert!(!charge.get_entity().is_removed());
            world.tick(&server).await?;

            assert_eq!(owner.get_entity().tick_count.load(Relaxed), 0);
            assert!(
                charge.get_entity().is_removed(),
                "the charge must hit the block"
            );
            assert_eq!(
                *observer.tick.lock().unwrap_or_else(PoisonError::into_inner),
                Some(true),
                "the later entity must tick after the impact",
            );
            server.stop();
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn packet_observers_use_the_world_entity_tick_gate()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        assert!(!plugins_observe_entity_ticks(&server.plugin_manager));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(
                Arc::new(IgnoreEvent),
                EventPriority::Normal,
                None,
            );
        assert!(plugins_observe_entity_ticks(&server.plugin_manager));
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn teleport_listener_requires_ordered_entity_ticks() {
        let plugins = PluginManager::new(Vec::new());
        plugins.register_blocking::<EntityTeleportEvent, _>(
            Arc::new(IgnoreEvent),
            EventPriority::Normal,
            None,
        );
        assert!(plugins_observe_entity_ticks(&plugins));
    }

    #[test]
    fn combustion_listener_requires_ordered_entity_ticks() {
        let plugins = PluginManager::new(Vec::new());
        assert!(!plugins_observe_entity_ticks(&plugins));
        plugins.register_blocking::<EntityCombustEvent, _>(
            Arc::new(IgnoreEvent),
            EventPriority::Normal,
            None,
        );
        assert!(plugins_observe_entity_ticks(&plugins));
    }

    #[test]
    fn block_physics_listener_requires_serial_passive_writes() {
        use crate::plugin::{BoxFuture, EventRwHandler, api::events::EventPriority};
        use std::sync::Arc;

        struct PhysicsHandler;
        impl EventRwHandler<BlockPhysicsEvent> for PhysicsHandler {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<crate::server::Server>,
                _event: &'a mut BlockPhysicsEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(std::future::ready(()))
            }
        }

        let plugins = PluginManager::new(Vec::new());
        assert!(!plugins_observe_passive_block_writes(&plugins));
        plugins.register_blocking::<BlockPhysicsEvent, _>(
            Arc::new(PhysicsHandler),
            EventPriority::Normal,
            None,
        );
        assert!(plugins_observe_passive_block_writes(&plugins));
    }

    #[test]
    fn serial_schedule_retries_after_twenty_ticks_or_a_count_change() {
        let mut schedule = Schedule::default();
        assert!(!schedule.should_plan(1));
        assert!(schedule.should_plan(64));
        assert!(!schedule.record_plan(64));
        for _ in 0..19 {
            assert!(!schedule.should_plan(64));
        }
        assert!(schedule.should_plan(64));
        assert!(!schedule.record_plan(48));
        assert!(!schedule.should_plan(64));
        assert!(schedule.should_plan(65));
        assert!(!schedule.record_plan(49));
        assert!(!schedule.should_plan(65));
        assert!(schedule.should_plan(66));
        assert!(schedule.record_plan(32));
        assert!(schedule.should_plan(66));
        assert!(schedule.should_plan(66));
        assert!(!schedule.should_plan(1));
        assert!(!schedule.should_plan(1));
        assert!(schedule.should_plan(65));
        assert!(schedule.record_plan(48));
        assert!(schedule.should_plan(65));
    }

    #[expect(
        clippy::expect_used,
        reason = "Ordinary fixtures must fit the planning budget."
    )]
    fn islands(
        nodes: &[(i32, TickReach)],
        idle_entities: &[(i32, BoundingBox)],
        players: &[(i32, BoundingBox)],
    ) -> Vec<Vec<usize>> {
        partition(nodes, idle_entities, players)
            .expect("ordinary fixture exceeded the planning budget")
            .islands
    }

    fn partition_test_reaches(reaches: &[TickReach]) -> Vec<Vec<usize>> {
        let nodes: Vec<_> = reaches
            .iter()
            .cloned()
            .enumerate()
            .map(|(id, reach)| (id as i32, reach))
            .collect();
        islands(&nodes, &[], &[])
    }

    fn cube(x: f64, size: f64) -> BoundingBox {
        BoundingBox::new(
            Vector3::new(x, 64.0, 0.0),
            Vector3::new(x + size, 64.0 + size, size),
        )
    }

    fn node(id: i32, x: f64, range: f64) -> (i32, TickReach) {
        let body = cube(x, 1.0);
        let area = body.expand(range, range, range);
        (
            id,
            TickReach {
                body,
                entities: area,
                players: area,
                block_reads: body,
                block_writes: None,
                global: false,
                links: Vec::new(),
            },
        )
    }

    #[test]
    fn incremental_grid_queries_match_all_inserted_boxes() -> Result<(), &'static str> {
        let mut grid = Grid::default();
        let mut query = Query::new(128);
        let mut budget = PlanningBudget::default();
        for slot in 0..128 {
            let min = if slot < 32 {
                Vector3::new(
                    f64::from(slot % 8) * 0.5 - 8.0,
                    f64::from(slot % 3) * 16.0,
                    f64::from(slot / 8) * 0.5 - 8.0,
                )
            } else {
                Vector3::new(
                    f64::from(slot % 19) * 4.0 - 36.0,
                    f64::from(slot % 5) * 16.0,
                    f64::from(slot / 19) * 4.0 - 16.0,
                )
            };
            let size = if slot == 0 {
                4.25
            } else if slot < 32 {
                0.25
            } else {
                [0.0, 0.25, 4.0, 4.25, 17.0][slot as usize % 5]
            };
            let mut body = BoundingBox::new(min, min + Vector3::new(size, 2.0, size));
            if slot % 9 == 0 {
                body.min.y = f64::NEG_INFINITY;
                body.max.y = f64::INFINITY;
            }
            grid.insert(slot as usize, body, &mut budget)
                .ok_or("grid budget exhausted")?;
            for area in [body, body.expand(16.0, 0.0, 16.0)] {
                let expected: Vec<_> = grid
                    .boxes
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, body)| overlaps(&area, body).then_some(slot))
                    .collect();
                let mut found = Vec::new();
                grid.for_each_overlapping(&mut query, &area, &mut budget, |slot| found.push(slot))
                    .ok_or("query budget exhausted")?;
                found.sort_unstable();
                assert_eq!(found, expected);
            }
        }
        Ok(())
    }

    #[test]
    fn partition_matches_pairwise_connected_components() {
        use rand::{RngExt, SeedableRng, rngs::StdRng};

        fn bounds(random: &mut StdRng) -> BoundingBox {
            let min = Vector3::new(
                f64::from(random.random_range(-16..16)) * 4.0,
                f64::from(random.random_range(-4..4)) * 16.0,
                f64::from(random.random_range(-16..16)) * 4.0,
            );
            let size = [0.25, 4.0, 4.25, 16.0, 32.0][random.random_range(0..5)];
            BoundingBox::new(min, min + Vector3::new(size, 2.0, size))
        }

        let mut random = StdRng::seed_from_u64(42);
        for _ in 0..32 {
            let nodes: Vec<_> = (0..64)
                .map(|id| {
                    let body = if id < 48 {
                        let min = Vector3::new(
                            f64::from(id % 6) * 0.5,
                            f64::from(id / 24) * 16.0,
                            f64::from(id / 6) * 0.5,
                        );
                        BoundingBox::new(min, min + Vector3::new(0.25, 2.0, 0.25))
                    } else {
                        bounds(&mut random)
                    };
                    let mut reads = bounds(&mut random);
                    reads.min.y = f64::NEG_INFINITY;
                    reads.max.y = f64::INFINITY;
                    (
                        id,
                        TickReach {
                            body,
                            entities: body.expand(0.5, 0.5, 0.5),
                            players: body.expand(4.0, 4.0, 4.0),
                            block_reads: reads,
                            block_writes: (id % 4 == 0).then(|| bounds(&mut random)),
                            global: false,
                            links: if id % 7 == 0 { vec![1000] } else { Vec::new() },
                        },
                    )
                })
                .collect();
            let idle: Vec<_> = (100..104).map(|id| (id, bounds(&mut random))).collect();
            let players: Vec<_> = (200..203).map(|id| (id, bounds(&mut random))).collect();
            let bodies: Vec<_> = nodes
                .iter()
                .map(|(id, reach)| (*id, reach.body))
                .chain(idle.iter().copied())
                .chain(players.iter().copied())
                .collect();
            // The extra vertex represents an external link shared by several nodes.
            let mut edges = vec![vec![false; bodies.len() + 1]; bodies.len() + 1];
            for (slot, (_, reach)) in nodes.iter().enumerate() {
                for (other, (_, body)) in bodies.iter().enumerate() {
                    let area = if other < nodes.len() + idle.len() {
                        &reach.entities
                    } else {
                        &reach.players
                    };
                    if overlaps(area, body) {
                        edges[slot][other] = true;
                        edges[other][slot] = true;
                    }
                }
                if !reach.links.is_empty() {
                    edges[slot][bodies.len()] = true;
                    edges[bodies.len()][slot] = true;
                }
                if let Some(writes) = reach.block_writes {
                    for (other, (_, reader)) in nodes.iter().enumerate() {
                        if overlaps(&writes, &reader.block_reads) {
                            edges[slot][other] = true;
                            edges[other][slot] = true;
                        }
                    }
                }
            }
            let mut visited = vec![false; edges.len()];
            let mut expected = Vec::new();
            for start in 0..nodes.len() {
                if visited[start] {
                    continue;
                }
                let mut pending = VecDeque::from([start]);
                let mut component = Vec::new();
                visited[start] = true;
                while let Some(slot) = pending.pop_front() {
                    if slot < nodes.len() {
                        component.push(slot);
                    }
                    for (other, connected) in edges[slot].iter().enumerate() {
                        if *connected && !visited[other] {
                            visited[other] = true;
                            pending.push_back(other);
                        }
                    }
                }
                component.sort_unstable();
                expected.push(component);
            }
            assert_eq!(islands(&nodes, &idle, &players), expected);
        }
    }

    #[test]
    fn a_failed_partition_leaves_no_links_or_writers_for_the_next_tick() {
        let mut nodes = [
            node(i32::MAX, 0.0, 0.0),
            node(-1, 96.0, 0.0),
            node(7, 48.0, 0.0),
        ];
        nodes[0].1.links.push(42);
        nodes[1].1.links.push(42);
        nodes[2].1.block_writes = Some(cube(0.0, f64::INFINITY));
        assert!(partition(&nodes, &[], &[]).is_none());

        nodes[2].1.block_writes = None;
        nodes[0].1.links.clear();
        nodes[1].1.links.clear();
        assert_eq!(islands(&nodes, &[], &[]), [vec![0], vec![1], vec![2]]);
        nodes[2].1.links.push(i32::MAX);
        assert_eq!(islands(&nodes, &[], &[]), [vec![0, 2], vec![1]]);
    }

    #[test]
    fn nested_plans_keep_separate_buffers_and_release_oversized_storage() {
        PlanningBuffers::with(|buffers| {
            buffers.indices.push(17);
            let nodes = [node(1, 0.0, 0.0), node(2, 0.0, 0.0)];
            assert_eq!(islands(&nodes, &[], &[]), [vec![0, 1]]);
            assert_eq!(buffers.indices, [17]);
        });
        PlanningBuffers::with(|buffers| {
            assert!(buffers.indices.is_empty());
            assert!(buffers.indices.capacity() > 0);
            buffers.indices.reserve(MAX_RETAINED_ENTRIES + 1);
        });
        PlanningBuffers::with(|buffers| assert_eq!(buffers.indices.capacity(), 0));
    }

    #[test]
    fn entities_out_of_reach_tick_apart_in_original_order() {
        let nodes = [
            node(10, 0.0, 0.5),
            node(11, 100.0, 0.5),
            node(12, 1.5, 0.5),
            node(13, 200.0, 0.5),
        ];
        assert_eq!(islands(&nodes, &[], &[]), [vec![0, 2], vec![1], vec![3]]);
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn boat_pickup_reach_includes_idle_mobs() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, passive::pig::PigEntity, vehicle::boat::BoatEntity};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let boat = BoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::OAK_BOAT,
        ));
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.2, 64.0, 0.0),
            &EntityType::PIG,
        ));
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        let reaches = resolve(vec![EntityReach::of(&boat, &config)], &config)
            .ok_or("unexpected serial fallback")?;
        let nodes = vec![(boat.get_entity().entity_id, reaches[0].clone())];
        let idle = [(
            pig.get_entity().entity_id,
            pig.get_entity().bounding_box.load(),
        )];
        let result = partition(&nodes, &idle, &[]).ok_or("unexpected serial fallback")?;
        assert_eq!(result.island_of.get(&pig.get_entity().entity_id), Some(&0));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn moving_boat_links_listeners_beyond_its_initial_event_area()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, passive::allay::AllayEntity, vehicle::boat::BoatEntity};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let boat = BoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(14.0, 64.0, 0.0),
            &EntityType::OAK_BOAT,
        ));
        let allay = AllayEntity::new(Entity::new(
            world.clone(),
            Vector3::new(32.5, 64.0, 0.0),
            &EntityType::ALLAY,
        ));
        world.add_entity_silent(allay.clone());
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        let listener_id = allay.get_entity().entity_id;
        let initial_area = crate::world::game_event::notified_area(
            boat.get_entity().pos.load(),
            GameEvent::EntityMount.notification_radius(),
        );
        assert!(allay.get_entity().pos.load().x > initial_area.max.x);
        boat.get_entity()
            .velocity
            .store(Vector3::new(5.0, 0.0, 0.0));
        let mut reaches = resolve(vec![EntityReach::of(&boat, &config)], &config)
            .ok_or("unexpected serial fallback")?;
        include_vehicle_event_listeners(
            &mut reaches,
            [&boat as &dyn EntityBase].into_iter(),
            &world,
            &world.entities.load_full(),
        )
        .ok_or("unexpected link budget fallback")?;
        assert!(reaches[0].links.contains(&listener_id));

        let base = boat.get_entity();
        base.velocity.store(Vector3::new(0.0, 0.0, 0.0));
        let mut reaches = resolve(vec![EntityReach::of(&boat, &config)], &config)
            .ok_or("unexpected serial fallback")?;
        let motion = Vector3::new(-8.0, 0.0, 0.0);
        let area = vehicle_event_area(&reaches[0].body);
        assert!(allay.get_entity().bounding_box.load().min.x > area.max.x);
        base.record_vehicle_movement(base.pos.load() - motion, motion, motion);
        include_vehicle_event_listeners(
            &mut reaches,
            [&boat as &dyn EntityBase].into_iter(),
            &world,
            &world.entities.load_full(),
        )
        .ok_or("unexpected link budget fallback")?;
        assert!(reaches[0].links.contains(&listener_id));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vehicle_links_a_listener_that_can_move_into_event_range()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::passive::allay::AllayEntity;

        let directory = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&directory);
        let cart = AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            Vector3::new(14.0, 64.0, 0.0),
            &EntityType::MINECART,
        ));
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        let mut reaches =
            resolve(vec![EntityReach::of(&cart, &config)], &config).ok_or("unexpected fallback")?;
        let area = vehicle_event_area(&reaches[0].body);
        let listener = AllayEntity::new(Entity::new(
            world.clone(),
            Vector3::new(area.max.x + 1.0, 64.0, 0.0),
            &EntityType::ALLAY,
        ));
        world.add_entity_silent(listener.clone());
        let listener_id = listener.get_entity().entity_id;
        let bounds = listener.get_entity().bounding_box.load();
        assert!(!overlaps(&area, &bounds));
        assert!(!reaches[0].links.contains(&listener_id));
        reaches.push(TickReach::conservative(&bounds, 2.0, Vec::new()));
        include_vehicle_event_listeners(
            &mut reaches,
            [&cart as &dyn EntityBase, listener.as_ref()].into_iter(),
            &world,
            &world.entities.load_full(),
        )
        .ok_or("unexpected link budget fallback")?;
        assert!(reaches[0].links.contains(&listener_id));
        world.level.shutdown().await;
        Ok(())
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn cart_splash_dispatch_reaches_a_loaded_idle_listener()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::passive::allay::AllayEntity;

        let folder = tempfile::tempdir()?;
        let (server, world) = crate::world::vehicle_tests::vehicle_world(&folder).await?;
        let chunk = load_contact_chunks(&world);
        chunk.set_block_absolute_y(14, 64, 8, Block::WATER.default_state.id);
        let listener = AllayEntity::new(Entity::new(
            world.clone(),
            Vector3::new(29.5, 64.0, 8.5),
            &EntityType::ALLAY,
        ));
        let listener_id = listener.get_entity().entity_id;
        let bounds = listener.get_entity().bounding_box.load();
        assert!(world.add_entity_silent(listener));
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            Vector3::new(14.5, 65.25, 8.5),
            &EntityType::MINECART,
        )));
        assert!(world.add_entity_silent(cart.clone()));
        let base = cart.get_entity();
        base.set_has_no_gravity(true);
        base.first_tick.store(false, Relaxed);
        base.velocity.store(Vector3::new(0.0, -0.55, 0.0));
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        let mut reaches = resolve(vec![EntityReach::of(cart.as_ref(), &config)], &config)
            .ok_or("unexpected serial reach")?;
        assert!(!overlaps(&reaches[0].entities, &bounds));
        include_vehicle_event_listeners(
            &mut reaches,
            [cart.as_ref() as &dyn EntityBase].into_iter(),
            &world,
            &world.entities.load_full(),
        )
        .ok_or("unexpected link budget fallback")?;
        let nodes = [(base.entity_id, reaches.remove(0))];
        let islands = partition(&nodes, &[(listener_id, bounds)], &[])
            .ok_or("unexpected serial partition")?;
        assert_eq!(islands.island_of.get(&listener_id), Some(&0));

        OBSERVED_REACH.replace(Some(Vec::new()));
        enter(&islands, base.entity_id);
        cart.tick(cart.as_ref(), &server);
        leave();
        let reached = OBSERVED_REACH
            .take()
            .ok_or("missing cart reach observations")?;
        assert!(base.touching_water.load(Relaxed));
        assert!(reached.contains(&listener_id));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vehicle_pickup_serializes_leash_side_effects() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::sync::Arc;

        use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

        use crate::entity::{
            Entity, decoration::leash_knot::LeashKnotEntity, passive::pig::PigEntity,
            vehicle::boat::BoatEntity,
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::OAK_BOAT,
        )));
        let cart = AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::MINECART,
        ));
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.2, 64.0, 0.0),
            &EntityType::PIG,
        ));
        let holder: Arc<dyn EntityBase> = Arc::new(LeashKnotEntity::new(Entity::new(
            world.clone(),
            Vector3::new(50.0, 64.0, 0.0),
            &EntityType::LEASH_KNOT,
        )));
        assert!(pig.audited_reach().is_some());
        let config = EntityIslandsConfig::default();
        assert!(resolve(vec![EntityReach::of(&cart, &config)], &config).is_some());
        pig.get_entity().attach_leash(&holder);
        let pig_report = || EntityReach::of(pig.as_ref(), &config);
        assert!(resolve(vec![pig_report()], &config).is_some());
        // Idle vehicles are indexed at resolution, even without a tick report.
        let before_vehicle = pig_report();
        world.add_entity_silent(boat.clone());
        world.add_entity_silent(pig.clone());
        assert!(resolve(vec![before_vehicle], &config).is_none());
        boat.get_entity().set_pos(Vector3::new(500.0, 64.0, 0.0));
        assert!(resolve(vec![pig_report()], &config).is_some());
        // A remote hull too large to index must exhaust the plan, not skip the query.
        let hull = &boat.get_entity().bounding_box;
        let remote = hull.load();
        hull.store(remote.expand(0.0, 0.0, 1.0e8));
        assert!(resolve(vec![pig_report()], &config).is_none());
        hull.store(remote);
        assert!(resolve(vec![EntityReach::of(&cart, &config)], &config).is_none());
        boat.get_entity().set_pos(Vector3::new(0.0, 64.0, 0.0));
        assert!(resolve(vec![EntityReach::of(boat.as_ref(), &config)], &config).is_none());

        pig.get_entity().set_pos(Vector3::new(1.35, 64.0, 0.0));
        pig.get_entity()
            .velocity
            .store(Vector3::new(-0.25, 0.0, 0.0));
        let boat_reach = EntityReach::of(boat.as_ref(), &config);
        let EntityReach::PickupVehicle { reach, .. } = &boat_reach else {
            return Err("expected conservative boat reach".into());
        };
        assert!(!reach.global);
        assert!(resolve(vec![pig_report(), boat_reach], &config).is_none());

        holder.get_entity().set_pos(Vector3::new(5.0, 64.0, 0.0));
        world.add_entity_silent(holder.clone());
        let mut holder_nbt = NbtCompound::new();
        holder_nbt.put_uuid("UUID", holder.get_entity().entity_uuid);
        for saved in [
            NbtTag::Compound(holder_nbt),
            NbtTag::IntArray(vec![5, 64, 0]),
        ] {
            let entity = pig.get_entity();
            let mut nbt = NbtCompound::new();
            nbt.put("leash", saved);
            entity.read_leash_data(&nbt);
            assert!(!entity.is_leashed());
            assert!(pig.audited_reach().is_none());
            for x in [1.2, 1.35] {
                entity.set_pos(Vector3::new(x, 64.0, 0.0));
                let boat_reach = EntityReach::of(boat.as_ref(), &config);
                let EntityReach::PickupVehicle { reach, .. } = &boat_reach else {
                    return Err("expected conservative boat reach".into());
                };
                assert!(!reach.global, "leashes are checked during resolution");
                assert!(resolve(vec![pig_report(), boat_reach], &config).is_none());
            }
            boat.get_entity().add_passenger(boat.clone(), pig.clone());
            assert!(resolve(vec![pig_report()], &config).is_none());
            entity.tick_leash(pig.as_ref());
            assert!(entity.is_leashed());
            assert!(!entity.has_vehicle());
            assert!(!boat.get_entity().has_passenger(entity.entity_id));
        }
        boat.get_entity().set_pos(Vector3::new(500.0, 64.0, 0.0));
        world.add_entity_silent(Arc::new(cart));
        assert!(resolve(vec![pig_report()], &config).is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn boat_drops_require_serial_ticks_with_an_item_spawn_listener()
    -> crate::world::vehicle_tests::TestResult {
        use crate::plugin::{BoxFuture, EventPriority, EventRwHandler};
        use crate::world::vehicle_tests::{CENTER, vehicle_world};

        struct ObserveDrops;
        impl EventRwHandler<ItemSpawnEvent> for ObserveDrops {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                _: &'a mut ItemSpawnEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async {})
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let boat = BoatEntity::new(Entity::new(world, CENTER, &EntityType::OAK_BOAT));
        let config = EntityIslandsConfig::default();
        let plan = || resolve(vec![EntityReach::of(&boat, &config)], &config);
        assert!(plan().is_some());
        server
            .plugin_manager
            .register_blocking::<ItemSpawnEvent, _>(
                Arc::new(ObserveDrops),
                EventPriority::Normal,
                None,
            );
        assert!(!plugins_observe_entity_ticks(&server.plugin_manager));
        assert!(plan().is_none());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn boat_pickup_fallback_requires_a_potential_contact_and_an_available_seat()
    -> crate::world::vehicle_tests::TestResult {
        use crate::entity::passive::pig::PigEntity;
        use crate::world::vehicle_tests::{CENTER, java_rider, vehicle_world};

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        let pig: Arc<dyn EntityBase> = PigEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(128.0, 0.0, 0.0),
            &EntityType::PIG,
        ));
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        let needs_order = || {
            let tickable = [&boat, &pig];
            let reports = [&boat, &pig]
                .map(|actor| EntityReach::of(actor.as_ref(), &config))
                .into();
            let reaches = resolve(reports, &config)?;
            let hull = boat.get_entity().bounding_box.load();
            assert!(reaches[0].body.max.x >= hull.max.x + PICKUP_RANGE);
            let nodes: Vec<_> = [&boat, &pig]
                .map(|actor| actor.get_entity().entity_id)
                .into_iter()
                .zip(reaches)
                .collect();
            boat_may_pick_up_ticking_mob(&tickable, &nodes)
        };

        assert_eq!(needs_order(), Some(false));
        let hull = boat.get_entity().bounding_box.load();
        let pig_x = hull.max.x + f64::from(pig.get_entity().width()) * 0.5 + PICKUP_RANGE * 0.5;
        pig.get_entity()
            .set_pos(Vector3::new(pig_x, CENTER.y, CENTER.z));
        assert!(!hull.intersects(&pig.get_entity().bounding_box.load()));
        assert_eq!(needs_order(), Some(true));

        let passengers = [0, 1].map(|_| {
            let occupant = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
            let id = occupant.get_entity().entity_id;
            assert!(boat.get_entity().add_passenger(boat.clone(), occupant));
            id
        });
        assert_eq!(needs_order(), Some(false));
        for id in passengers {
            boat.get_entity().remove_passenger(id);
        }
        assert_eq!(needs_order(), Some(true));
        let (player, _peer) = java_rider(&server, &world, "Notch")?;
        player.get_entity().set_pos(CENTER);
        assert!(boat.get_entity().add_passenger(boat.clone(), player));
        assert_eq!(needs_order(), Some(false));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn boat_pickup_follows_the_entity_list_for_its_first_ride_tick()
    -> crate::world::vehicle_tests::TestResult {
        use crate::entity::passive::pig::PigEntity;
        use std::sync::atomic::Ordering::Relaxed;

        for boat_first in [true, false] {
            let folder = tempfile::tempdir()?;
            let server = low_margin_ejection_server(&folder).await?;
            let world = server.worlds.load().first().cloned().ok_or("No world")?;
            world.level.loaded_chunks.insert(
                Vector2::new(0, 0),
                pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
            );
            let at = Vector3::new(8.5, 64.0, 8.5);
            let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
                world.clone(),
                at,
                &EntityType::OAK_BOAT,
            )));
            let pig: Arc<dyn EntityBase> =
                PigEntity::new(Entity::new(world.clone(), at, &EntityType::PIG));
            let roots = if boat_first {
                [&boat, &pig]
            } else {
                [&pig, &boat]
            };
            for root in roots {
                root.get_entity().set_has_no_gravity(true);
                world.add_entity_silent(root.clone());
            }
            let population = add_ejection_planner_population(&world);
            assert!(!pig.get_entity().has_vehicle());
            assert_eq!(pig.get_entity().tick_count.load(Relaxed), 0);

            world.tick(&server).await?;

            assert!(boat.get_entity().has_passenger(pig.get_entity().entity_id));
            // Vanilla revisits a mob that already had its own turn when its boat gets a rider.
            assert_eq!(
                pig.get_entity().tick_count.load(Relaxed),
                if boat_first { 1 } else { 2 }
            );
            let (entity_count, ticks_until_probe) = {
                let schedule = world
                    .island_schedule
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (schedule.entity_count, schedule.ticks_until_probe)
            };
            assert_eq!(entity_count, population);
            assert_eq!(ticks_until_probe, SERIAL_PROBE_INTERVAL - 1);
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn boat_ejection_preserves_world_tick_order() -> crate::world::vehicle_tests::TestResult {
        for ejection_first in [true, false] {
            let serial = tick_ejection_at_peer(ejection_first, false).await?;
            let planned = tick_ejection_at_peer(ejection_first, true).await?;
            assert_eq!(planned, serial);
            if ejection_first {
                assert!(planned.x < 0.0, "the peer pushed the player after ejection");
            } else {
                assert_eq!(
                    planned,
                    Vector3::default(),
                    "the peer ticked before ejection"
                );
            }
        }
        Ok(())
    }

    async fn tick_ejection_at_peer(
        ejection_first: bool,
        plan_ejection_tick: bool,
    ) -> Result<Vector3<f64>, Box<dyn std::error::Error>> {
        use std::sync::{PoisonError, atomic::Ordering::Relaxed};

        use crate::world::vehicle_tests::java_rider;

        let folder = tempfile::tempdir()?;
        let server = low_margin_ejection_server(&folder).await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        world.set_game_rule(
            &pumpkin_data::game_rules::GameRule::SpawnMobs,
            pumpkin_data::game_rules::GameRuleValue::Bool(false),
        );
        add_ejection_test_column(&world);

        let start = Vector3::new(8.5, 64.45, 8.5);
        let ejecting = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            start,
            &EntityType::OAK_BOAT,
        )));
        let peer = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(6.25, 64.0, 8.5),
            &EntityType::OAK_BOAT,
        )));
        let boats = if ejection_first {
            [&ejecting, &peer]
        } else {
            [&peer, &ejecting]
        };
        for boat in boats {
            world.add_entity_silent(boat.clone());
        }
        let (rider, _connection) = java_rider(&server, &world, "Notch")?;
        let passenger = rider.get_entity();
        passenger.set_pos(start);
        passenger.set_rotation(90.0, 0.0);
        assert!(ejecting.get_entity().add_passenger_with_capacity(
            ejecting.clone(),
            rider.clone(),
            2
        ));

        let population = add_ejection_planner_population(&world);
        assert!(!plugins_observe_entity_ticks(&server.plugin_manager));

        for _ in 0..58 {
            ejecting.tick(ejecting.as_ref(), &server);
            assert!(passenger.has_vehicle());
        }
        assert!(!ejecting.vehicle_requires_serial_tick());
        world.tick(&server).await?;
        assert!(passenger.has_vehicle());
        assert_eq!(peer.get_entity().velocity.load(), Vector3::default());
        {
            let mut schedule = world
                .island_schedule
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert_eq!(schedule.entity_count, population);
            assert_eq!(
                schedule.ticks_until_probe, 0,
                "the preceding world tick used islands"
            );
            if !plan_ejection_tick {
                assert!(!schedule.record_plan(population));
            }
        }
        assert!(ejecting.vehicle_requires_serial_tick());

        world.tick(&server).await?;

        let serial_ticks_left = world
            .island_schedule
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ticks_until_probe;
        let expected = SERIAL_PROBE_INTERVAL - if plan_ejection_tick { 1 } else { 2 };
        assert_eq!(
            serial_ticks_left, expected,
            "the planner rejected the ejection tick"
        );
        assert_eq!(peer.get_entity().tick_count.load(Relaxed), 2);
        assert!(!passenger.has_vehicle());
        assert!(!ejecting.get_entity().has_passengers());
        let exit = passenger.pos.load();
        assert!(
            (7.1..7.3).contains(&exit.x),
            "the rider exited west to the stone floor"
        );
        assert!(
            (exit.y - 64.0).abs() < 1.0e-9,
            "the rider found the dry exit"
        );
        let peer_velocity = peer.get_entity().velocity.load();
        world.level.shutdown().await;
        Ok(peer_velocity)
    }

    fn add_ejection_test_column(world: &World) {
        use pumpkin_data::block_properties::BubbleColumnLikeProperties;
        use pumpkin_world::chunk::ChunkData;

        let chunk = ChunkData::empty_sync(0, 0);
        for x in 5..=9 {
            for z in 7..=9 {
                chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
            }
        }
        let column = BubbleColumnLikeProperties { r#drag: true }.to_state_id(&Block::BUBBLE_COLUMN);
        chunk.set_block_absolute_y(8, 64, 8, column);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    }

    fn add_ejection_planner_population(world: &Arc<World>) -> usize {
        use crate::entity::Entity;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::PoisonError;

        // Two distant groups meet the minimum tick population without creating a dominant island.
        let population = MIN_PARALLEL_ENTITIES;
        let distant_chunks = [5, 10];
        world
            .forced_chunks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend([0, 5, 10].map(|x| Vector2::new(x, 0)));
        for chunk_x in distant_chunks {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(chunk_x, 0), ChunkData::empty_sync(chunk_x, 0));
            for _ in 0..(population - 2) / 2 {
                let pos = Vector3::new(f64::from(chunk_x * 16) + 8.5, 64.0, 8.5);
                world.add_entity_silent(Arc::new(Entity::new(
                    world.clone(),
                    pos,
                    &EntityType::MARKER,
                )));
            }
        }
        assert_eq!(world.entities.load().len(), population);
        population
    }

    async fn low_margin_ejection_server(
        folder: &tempfile::TempDir,
    ) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
        use crate::data::VanillaData;
        use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};

        let basic = BasicConfiguration {
            default_level_name: folder.path().join("world").to_string_lossy().into_owned(),
            allow_nether: false,
            allow_end: false,
            allow_chat_reports: false,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        advanced.world.entity_islands = EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        Ok(Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?)
    }

    #[test]
    fn one_sided_reach_joins_both_entities() {
        let nodes = [node(10, 0.0, 30.0), node(11, 25.0, 0.0)];
        assert_eq!(islands(&nodes, &[], &[]), [vec![0, 1]]);
    }

    #[tokio::test]
    async fn detonating_tnt_preserves_world_tick_order() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, tnt::TNTEntity};
        use pumpkin_nbt::compound::NbtCompound;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let tnt = TNTEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.0, 64.0, 0.0),
                &EntityType::TNT,
            ),
            TNTEntity::DEFAULT_POWER,
            TNTEntity::DEFAULT_FUSE,
        );
        let config = EntityIslandsConfig::default();
        for fuse in [2, 1, 0] {
            let mut nbt = NbtCompound::new();
            nbt.put_short("fuse", fuse);
            nbt.put_float("explosion_power", 128.0);
            tnt.read_custom_nbt(&nbt);
            let reaches = resolve(vec![EntityReach::of(&tnt, &config)], &config);
            if fuse <= 1 {
                assert!(reaches.is_none());
                continue;
            }
            let reaches = reaches.ok_or("unexpected serial fallback")?;
            let nodes = [
                (tnt.get_entity().entity_id, reaches[0].clone()),
                node(-1, 150.0, 0.0),
                node(-2, 400.0, 0.0),
            ];
            assert_eq!(islands(&nodes, &[], &[]), [vec![0], vec![1], vec![2]]);
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn unaudited_living_motion_joins_entities_at_the_destination()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, mob::zombie::zombie::ZombieEntity};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let zombie = ZombieEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::ZOMBIE,
        ));
        assert!(zombie.audited_reach().is_none());
        let config = EntityIslandsConfig::default();
        for speed in [0.0, -96.0, 96.0] {
            zombie
                .get_entity()
                .velocity
                .store(Vector3::new(speed, 0.0, 0.0));
            let reaches = resolve(vec![EntityReach::of(zombie.as_ref(), &config)], &config)
                .ok_or("unexpected serial fallback")?;
            let nodes = [
                (zombie.get_entity().entity_id, reaches[0].clone()),
                node(-1, 96.0, 0.0),
                node(-2, -96.0, 0.0),
            ];
            if speed == 0.0 {
                assert_eq!(islands(&nodes, &[], &[]), [vec![0], vec![1], vec![2]]);
            } else {
                let destination = if speed > 0.0 { 1 } else { 2 };
                assert!(islands(&nodes, &[], &[])[0].contains(&destination));
            }
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn cells_covered_by_a_large_reach_still_respect_height() {
        let mut low = node(10, 0.0, 0.0);
        low.1.body = BoundingBox::new(Vector3::new(1.0, 0.0, 1.0), Vector3::new(2.0, 1.0, 2.0));
        let mut wide = node(11, 40.0, 0.0);
        wide.1.entities = BoundingBox::new(
            Vector3::new(-64.0, 60.0, -64.0),
            Vector3::new(64.0, 70.0, 64.0),
        );
        assert_eq!(islands(&[low, wide], &[], &[]), [vec![0], vec![1]]);
    }

    #[test]
    fn idle_entities_players_and_links_bridge_islands() {
        let nodes = [node(10, 0.0, 1.0), node(11, 4.0, 1.0)];
        assert_eq!(islands(&nodes, &[], &[]), [vec![0], vec![1]]);
        assert_eq!(islands(&nodes, &[(20, cube(2.0, 1.0))], &[]), [vec![0, 1]]);
        assert_eq!(islands(&nodes, &[], &[(30, cube(2.0, 1.0))]), [vec![0, 1]]);
        let mut linked = nodes;
        linked[0].1.links.push(40);
        linked[1].1.links.push(40);
        assert_eq!(islands(&linked, &[], &[]), [vec![0, 1]]);
    }

    #[test]
    fn block_changes_join_entities_reading_those_blocks() {
        let mut nodes = [node(10, 0.0, 0.0), node(11, 30.0, 0.0)];
        assert_eq!(islands(&nodes, &[], &[]), [vec![0], vec![1]]);
        nodes[0].1.block_writes = Some(nodes[0].1.body.expand(17.0, 17.0, 17.0));
        nodes[1].1.block_reads = nodes[1].1.body.expand(10.0, 10.0, 10.0);
        assert_eq!(islands(&nodes, &[], &[]), [vec![0], vec![1]]);
        nodes[1].1.block_reads = nodes[1].1.body.expand(15.0, 15.0, 15.0);
        assert_eq!(islands(&nodes, &[], &[]), [vec![0, 1]]);
    }

    #[test]
    fn a_global_entity_serializes_the_tick() {
        let mut nodes = [node(10, 0.0, 0.0), node(11, 300.0, 0.0)];
        nodes[1].1.global = true;
        assert!(partition(&nodes, &[], &[]).is_none());
    }

    #[test]
    fn passive_block_writes_join_attackers_to_remote_readers_and_writers()
    -> Result<(), &'static str> {
        let nodes = [
            node(10, 1.0, 1.0),
            node(11, 100.0, 0.0),
            node(12, 500.0, 0.0),
            node(13, 900.0, 1.0),
        ];
        let idle = [(20, cube(0.0, 1.0)), (21, cube(901.0, 1.0))];
        let writes = [(20, cube(100.0, 2.0)), (21, cube(102.0, 1.0))].map(|(id, blocks)| {
            (
                id,
                PassiveBlockWrites {
                    blocks,
                    notification_radius: 0.0,
                },
            )
        });
        assert_eq!(
            islands(&nodes, &idle, &[]),
            [vec![0], vec![1], vec![2], vec![3]]
        );
        let planned = partition_with_passive_writes(&nodes, &idle, &[], &writes)
            .ok_or("ordinary writes exceed the budget")?;
        assert_eq!(planned.islands, [vec![0, 1, 3], vec![2]]);
        Ok(())
    }

    fn assert_box(actual: &BoundingBox, expected: &BoundingBox) {
        assert_eq!((actual.min, actual.max), (expected.min, expected.max));
    }

    fn audited(x: f64) -> EntityReach {
        EntityReach::Audited(AuditedReach {
            bounding_box: cube(x, 1.0),
            motion: (0.25, 0.5),
            entities: 0.0,
            players: 0.0,
            block_reads: 0.0,
            route: None,
            changes_blocks: false,
            global: false,
            links: Vec::new(),
        })
    }

    #[tokio::test]
    async fn large_contact_scans_request_serial_ticking() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let EntityReach::Audited(mut reach) = audited(0.0) else {
            return Err("expected audited reach".into());
        };
        for motion in [8.0, f64::INFINITY, f64::NAN] {
            reach.motion = (motion, motion);
            reach.global = false;
            reach.scan_contact_blocks(&world);
            assert!(reach.global);
            assert!(
                resolve(
                    vec![EntityReach::Audited(reach.clone())],
                    &EntityIslandsConfig::default()
                )
                .is_none()
            );
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn large_follow_ranges_exhaust_planning_without_changing_attributes()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity,
            mob::{Mob, zombie::zombie::ZombieEntity},
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let zombie = ZombieEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::ZOMBIE,
        ));
        zombie
            .get_mob_entity()
            .living_entity
            .set_attribute_base(&Attributes::FOLLOW_RANGE, 1000.0);
        let config = EntityIslandsConfig::default();
        let reports = (0..16)
            .map(|_| EntityReach::of(zombie.as_ref(), &config))
            .collect();
        assert!(resolve(reports, &config).is_none());
        assert_eq!(
            zombie
                .get_mob_entity()
                .living_entity
                .get_attribute_value(&Attributes::FOLLOW_RANGE),
            1000.0
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn broad_queries_exhaust_the_budget_without_clipping_the_query() -> Result<(), &'static str> {
        let mut grid = Grid::default();
        let mut budget = PlanningBudget::default();
        for slot in 0..64 {
            grid.insert(slot, cube((slot % 8) as f64 * 0.5, 0.25), &mut budget)
                .ok_or("insertion refused")?;
        }
        grid.insert(64, cube(900.0, 1.0), &mut budget)
            .ok_or("distant insertion refused")?;
        assert!(grid.refined);
        let mut query = Query::new(65);
        let area = cube(0.0, 1.0).expand(1000.0, 0.0, 1000.0);
        let mut found = Vec::new();
        grid.for_each_overlapping(&mut query, &area, &mut budget, |slot| found.push(slot))
            .ok_or("first query refused")?;
        found.sort_unstable();
        assert_eq!(found, (0..65).collect::<Vec<_>>());
        assert!(
            grid.for_each_overlapping(&mut query, &area, &mut budget, |_| {})
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn oversized_and_nonfinite_partition_bounds_request_serial_ticking() {
        for bound in [1.0e20, f64::INFINITY, f64::NAN] {
            let mut nodes = [node(0, 0.0, 0.0), node(1, 20.0, 0.0)];
            nodes[0].1.entities = nodes[0].1.entities.expand(bound, 0.0, bound);
            assert!(partition(&nodes, &[], &[]).is_none());
            nodes[0].1.entities = nodes[0].1.body;
            nodes[0].1.block_reads = nodes[0].1.body.expand(bound, 0.0, bound);
            nodes[1].1.block_writes = Some(nodes[1].1.body);
            assert!(partition(&nodes, &[], &[]).is_none());
        }
        let nodes: Vec<_> = (0..2000)
            .map(|id| node(id, f64::from(id) * 4.0, 0.5))
            .collect();
        assert!(partition(&nodes, &[], &[]).is_some());
    }

    #[tokio::test]
    async fn oversized_write_queries_leave_pruning_results_unused()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        world.level.loaded_chunks.insert(
            Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        let mut reaches = vec![node(0, 1.0, 0.0).1, node(1, 32.0, 0.0).1];
        reaches[0].block_writes = Some(reaches[0].body);
        reaches[1].block_writes = Some(reaches[1].body.expand(10_000.0, 0.0, 10_000.0));
        assert!(
            prune_block_writes(
                &world,
                &mut reaches,
                &[BlockWriteCheck::Contact, BlockWriteCheck::Unconditional],
                &[],
            )
            .is_none()
        );
        assert!(reaches.iter().all(|reach| reach.block_writes.is_some()));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn earlier_cart_pushes_extend_boat_reach_at_zero_margin()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        let boat = BoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::OAK_BOAT,
        ));
        let carts: Vec<_> = (0..6)
            .map(|i| {
                let cart = AbstractMinecart::from_entity(Entity::new(
                    world.clone(),
                    Vector3::new(-1.0, 64.0, 0.01 * f64::from(i)),
                    &EntityType::MINECART,
                ));
                cart.get_entity()
                    .velocity
                    .store(Vector3::new(0.35, 0.0, 0.0));
                cart
            })
            .collect();
        let reach = |earlier: bool| {
            let mut reports = carts
                .iter()
                .map(|cart| EntityReach::of(cart, &config))
                .collect::<Vec<_>>();
            let index = if earlier { reports.len() } else { 0 };
            reports.insert(index, EntityReach::of(&boat, &config));
            resolve(reports, &config).map(|reaches| reaches[index].body.max.x)
        };
        let before = reach(false).ok_or("later carts forced serial planning")?;
        let after = reach(true).ok_or("earlier carts forced serial planning")?;
        assert!(after > before + PICKUP_RANGE);
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn only_earlier_pushers_grow_current_turn() -> Result<(), &'static str> {
        let alone = resolve(vec![audited(0.0)], &EntityIslandsConfig::default())
            .ok_or("unexpected serial fallback")?;
        assert_box(&alone[0].body, &cube(0.0, 1.0).expand(0.25, 0.5, 0.25));
        let crowded = resolve(
            vec![audited(0.0), audited(0.0), audited(0.0)],
            &EntityIslandsConfig::default(),
        )
        .ok_or("unexpected serial fallback")?;
        assert_box(&crowded[0].body, &alone[0].body);
        assert!(crowded[1].body.min.x < crowded[0].body.min.x);
        assert!(crowded[2].body.min.x < crowded[1].body.min.x);
        assert!(crowded[2].body.max.x > crowded[1].body.max.x);
        Ok(())
    }

    #[test]
    fn unaudited_neighbours_can_throw_audited_entities_around() -> Result<(), &'static str> {
        let zombie =
            EntityReach::Conservative(TickReach::conservative(&cube(10.0, 1.0), 10.0, Vec::new()));
        let reaches = resolve(
            vec![audited(0.0), zombie, audited(40.0)],
            &EntityIslandsConfig::default(),
        )
        .ok_or("unexpected serial fallback")?;
        // The zombie can both hit and push it.
        let thrown = EntityIslandsConfig::default().knockback_reach + PUSH_SPEED;
        assert_box(
            &reaches[0].body,
            &cube(0.0, 1.0).expand(0.25 + thrown, 0.5 + thrown, 0.25 + thrown),
        );
        assert!(reaches[0].block_writes.is_some());
        assert_box(&reaches[2].body, &cube(40.0, 1.0).expand(0.25, 0.5, 0.25));
        Ok(())
    }

    #[tokio::test]
    async fn contact_writers_propagate_through_a_reverse_ordered_chain()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        for x in 0..=4 {
            world.level.loaded_chunks.insert(
                Vector2::new(x, 0),
                pumpkin_world::chunk::ChunkData::empty_sync(x, 0),
            );
        }
        let mut reaches: Vec<_> = [30.0, 20.0, 10.0, 60.0]
            .into_iter()
            .map(|x| node(0, x, 0.0).1)
            .collect();
        // The seed reaches the second candidate, whose writes reach the first.
        reaches[0].block_writes = Some(cube(30.0, 1.0));
        reaches[1].block_writes = Some(cube(30.0, 1.0));
        reaches[2].block_writes = Some(cube(20.0, 1.0));
        reaches[3].block_writes = Some(cube(60.0, 1.0));
        let body = reaches[3].body;
        let reads = reaches[3].block_reads;
        prune_block_writes(
            &world,
            &mut reaches,
            &[
                BlockWriteCheck::Contact,
                BlockWriteCheck::Contact,
                BlockWriteCheck::Unconditional,
                BlockWriteCheck::Contact,
            ],
            &[],
        )
        .ok_or("unexpected pruning budget exhaustion")?;
        assert!(
            reaches[..3]
                .iter()
                .all(|reach| reach.block_writes.is_some())
        );
        assert!(reaches[3].block_writes.is_none());
        assert_box(&reaches[3].body, &body);
        assert_box(&reaches[3].block_reads, &reads);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn final_contact_region_keeps_hazards_and_missing_chunks_conservative()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), chunk.clone());
        let mut reach = node(0, 10.0, 0.0).1;
        reach.body = BoundingBox::new(Vector3::new(10.0, 64.0, 1.0), Vector3::new(18.0, 65.0, 2.0));
        reach.block_writes = Some(reach.body.expand(
            BLOCK_UPDATE_REACH,
            BLOCK_UPDATE_REACH,
            BLOCK_UPDATE_REACH,
        ));
        let original = reach.clone();
        prune_block_writes(
            &world,
            std::slice::from_mut(&mut reach),
            &[BlockWriteCheck::Contact],
            &[],
        )
        .ok_or("unexpected pruning budget exhaustion")?;
        assert!(reach.block_writes.is_some());
        let neighbor = pumpkin_world::chunk::ChunkData::empty_sync(1, 0);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(1, 0), neighbor.clone());
        neighbor.set_block_absolute_y(1, 63, 1, Block::STONE_PRESSURE_PLATE.default_state.id);
        prune_block_writes(
            &world,
            std::slice::from_mut(&mut reach),
            &[BlockWriteCheck::Contact],
            &[],
        )
        .ok_or("unexpected pruning budget exhaustion")?;
        assert!(reach.block_writes.is_some());
        neighbor.set_block_absolute_y(1, 63, 1, Block::AIR.default_state.id);
        prune_block_writes(
            &world,
            std::slice::from_mut(&mut reach),
            &[BlockWriteCheck::Contact],
            &[],
        )
        .ok_or("unexpected pruning budget exhaustion")?;
        assert!(reach.block_writes.is_none());
        assert_box(&reach.body, &original.body);
        world.level.shutdown().await;
        Ok(())
    }

    fn load_contact_chunks(world: &World) -> Arc<pumpkin_world::chunk::ChunkData> {
        let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
        for x in -1..=1 {
            for z in -1..=1 {
                let neighbour = if x == 0 && z == 0 {
                    chunk.clone()
                } else {
                    pumpkin_world::chunk::ChunkData::empty_sync(x, z)
                };
                world
                    .level
                    .loaded_chunks
                    .insert(Vector2::new(x, z), neighbour);
            }
        }
        chunk
    }

    #[tokio::test]
    async fn chest_cart_writes_only_bridge_elevated_readers_when_a_contact_block_is_near()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::Entity;
        use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = load_contact_chunks(&world);
        let pos = BlockPos::new(8, 40, 8);
        let cart = AbstractMinecart::new(
            world.clone(),
            Vector3::new(8.5, 40.0, 8.5),
            MinecartType::Chest,
        );
        let config = EntityIslandsConfig::default();
        let custom = Entity::new(
            world.clone(),
            cart.get_entity().pos.load(),
            &EntityType::CHEST_MINECART,
        );
        assert!(matches!(
            EntityReach::of(&custom, &config).block_write_check(&custom),
            BlockWriteCheck::Unconditional
        ));
        let report = EntityReach::of(&cart, &config);
        assert!(matches!(report, EntityReach::Conservative(_)));
        let check = report.block_write_check(&cart);
        let mut reader = node(1, 8.0, 0.0).1;
        reader.body =
            BoundingBox::new(Vector3::new(8.0, 200.0, 8.0), Vector3::new(9.0, 201.0, 9.0));
        reader.entities = reader.body;
        reader.players = reader.body;
        reader.block_reads = reader.body;
        reader.block_reads.min.y = f64::NEG_INFINITY;
        reader.block_reads.max.y = f64::INFINITY;
        let mut original = resolve(vec![report], &config).ok_or("unexpected serial fallback")?;
        original.push(reader);
        assert_eq!(partition_test_reaches(&original), [vec![0, 1]]);
        let prune = |reaches: &mut [TickReach]| {
            prune_block_writes(
                &world,
                reaches,
                &[check, BlockWriteCheck::Unconditional],
                &[],
            )
            .ok_or("unexpected pruning budget exhaustion")
        };
        let mut reaches = original.clone();
        prune(&mut reaches)?;
        assert_eq!(partition_test_reaches(&reaches), [vec![0], vec![1]]);
        assert_box(&reaches[0].body, &original[0].body);
        assert_box(&reaches[0].entities, &original[0].entities);
        assert_box(&reaches[0].block_reads, &original[0].block_reads);

        chunk.set_block_absolute_y(8, 39, 8, Block::DETECTOR_RAIL.default_state.id);
        let mut reaches = original.clone();
        prune(&mut reaches)?;
        assert_eq!(partition_test_reaches(&reaches), [vec![0, 1]]);

        chunk.set_block_absolute_y(8, 39, 8, Block::AIR.default_state.id);
        let mut reaches = original.clone();
        let mut writer = node(2, 100.0, 0.0).1;
        writer.block_writes = Some(BoundingBox::from_block(&pos.down()));
        reaches.push(writer);
        prune_block_writes(
            &world,
            &mut reaches,
            &[
                check,
                BlockWriteCheck::Unconditional,
                BlockWriteCheck::Unconditional,
            ],
            &[],
        )
        .ok_or("unexpected pruning budget exhaustion")?;
        assert!(reaches[0].block_writes.is_some());

        world.level.loaded_chunks.remove(&Vector2::new(0, 0));
        let mut reaches = original;
        prune(&mut reaches)?;
        assert!(reaches[0].block_writes.is_some());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vehicle_contact_planner_covers_history_and_remote_tripwire_hooks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{entity::Entity, world::vehicle_tests::TestContactVehicle};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let center = load_contact_chunks(&world);
        let position = Vector3::new(8.5, 64.0, 8.5);
        let vehicle =
            TestContactVehicle(Entity::new(world.clone(), position, &EntityType::MINECART));
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            ..Default::default()
        };
        let plan = |peer: TickReach| {
            let report = EntityReach::of(&vehicle, &config);
            let checks = [
                report.block_write_check(&vehicle),
                BlockWriteCheck::Unconditional,
            ];
            let mut reaches = resolve(vec![report], &config)?;
            reaches.push(peer);
            prune_block_writes(&world, &mut reaches, &checks, &[])?;
            Some(partition_test_reaches(&reaches))
        };
        let remote = BoundingBox::from_block(&BlockPos::new(48, 64, 8));
        let mut hook_reader = TickReach::conservative(&remote, 0.0, vec![]);
        hook_reader.block_reads = remote;
        hook_reader.block_writes = None;
        assert_eq!(plan(hook_reader.clone()), Some(vec![vec![0], vec![1]]));
        center.set_block_absolute_y(8, 64, 8, Block::TRIPWIRE.default_state.id);
        assert_eq!(plan(hook_reader), Some(vec![vec![0, 1]]));

        center.set_block_absolute_y(8, 64, 8, Block::AIR.default_state.id);
        let motion = Vector3::new(23.0, 0.0, 0.0);
        let earlier = BoundingBox::from_block(&BlockPos::floored_v(position - motion));
        let mut earlier_writer = TickReach::conservative(&earlier, 0.0, vec![]);
        earlier_writer.block_reads = earlier;
        earlier_writer.block_writes = Some(earlier);
        assert_eq!(plan(earlier_writer.clone()), Some(vec![vec![0], vec![1]]));
        vehicle
            .get_entity()
            .record_vehicle_movement(position - motion, motion, motion);
        assert_eq!(plan(earlier_writer), Some(vec![vec![0, 1]]));
        world.level.shutdown().await;
        Ok(())
    }
}
