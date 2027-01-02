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

#[cfg(debug_assertions)]
use std::sync::Arc;

use pumpkin_data::{Block, attributes::Attributes, entity::EntityType, tag, tag::Taggable};
use pumpkin_util::math::{
    boundingbox::BoundingBox, get_section_cord, position::BlockPos, vector2::Vector2,
    vector3::Vector3,
};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use pumpkin_config::world::EntityIslandsConfig;
use pumpkin_world::chunk::CHUNK_WIDTH;

use crate::block::blocks::redstone::SIGNAL_MAX;
use crate::entity::{
    DelayedLeash, EntityBase, projectile::wind_charge::WindChargeEntity, tnt::TNTEntity,
    vehicle::minecart::AbstractMinecart, velocity_transfer::PUSH_STRENGTH,
};
use crate::plugin::api::events::block::block_physics::BlockPhysicsEvent;
use crate::plugin::api::events::entity::entity_combust::EntityCombustEvent;
use crate::plugin::api::events::entity::entity_teleport::EntityTeleportEvent;
use crate::plugin::api::events::{
    block::{
        block_explode::BlockExplodeEvent, entity_block_form::EntityBlockFormEvent,
        farmland_trample::FarmlandTrampleEvent,
    },
    entity::{
        EntityBreedEvent, EntityChangeBlockEvent, EntityDamageByBlockEvent,
        EntityDamageByEntityEvent, EntityDamageEvent, EntityDeathEvent, EntityDismountEvent,
        EntityExplodeEvent, EntityMountEvent, EntityPoseChangeEvent, EntityResurrectEvent,
        EntitySpawnEvent, EntityTargetEvent, EntityToggleSitEvent, ExplosionPrimeEvent,
        FireworkExplodeEvent, PigZombieAngerEvent, PlayerDeathEvent, StriderTemperatureChangeEvent,
        entity_knockback::EntityKnockbackEvent,
        entity_knockback_by_entity::EntityKnockbackByEntityEvent,
    },
    vehicle::{
        vehicle_damage::VehicleDamageEvent, vehicle_enter::VehicleEnterEvent,
        vehicle_update::VehicleUpdateEvent,
    },
    world::GenericGameEvent,
};
use crate::plugin::{PluginManager, server::packet::PacketSentEvent};
use crate::world::World;

/// Reach of same-tick neighbour updates: a full wire line, the powered block and one component.
pub(crate) const BLOCK_UPDATE_REACH: f64 = SIGNAL_MAX as f64 + 2.0;

/// Grid cell size for medium boxes in refinable grids.
const CELL_SIZE: f64 = 16.0;
/// Grid cell size for coarse grids (`entity_grid`, `block_grid`, threats).
const COARSE_CELL_SIZE: f64 = 32.0;
/// Grid cell size for wide boxes (e.g. conservative reaches, players).
const WIDE_CELL_SIZE: f64 = 64.0;
const SMALL_CELL_SIZE: f64 = 4.0;
const MIN_COLUMN_DENSITY: usize = 32;

type ContactSectionCache = FxHashMap<(i32, i32, i32), bool>;

thread_local! {
    static CONTACT_SECTION_CACHE: std::cell::RefCell<Option<ContactSectionCache>> =
        const { std::cell::RefCell::new(None) };
}

/// Scoped per-thread cache for `contact_section_may_change_blocks` during parallel reach collection.
pub(in crate::world) struct ContactSectionCacheGuard {
    previous: Option<ContactSectionCache>,
}

impl ContactSectionCacheGuard {
    pub(in crate::world) fn new() -> Self {
        let previous =
            CONTACT_SECTION_CACHE.with_borrow_mut(|slot| slot.replace(FxHashMap::default()));
        Self { previous }
    }
}

impl Drop for ContactSectionCacheGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CONTACT_SECTION_CACHE.with_borrow_mut(|slot| *slot = previous);
    }
}

/// Largest speed one `Entity.push` adds.
const PUSH_SPEED: f64 = PUSH_STRENGTH * std::f64::consts::SQRT_2;

/// Extra motion covered by the contact block scan.
/// Covers base unarmed melee knockback (`0.8` max across any hit chain) plus slack.
const SCAN_SLACK: f64 = 0.85;

/// Upper bound on extra velocity added by any number of base unarmed melee hits
/// (`ATTACK_KNOCKBACK == 0`: geometric limit of `0.4 * 0.5^k` = `0.8` blocks/tick).
const BASE_MELEE_KNOCKBACK_REACH: f64 = 0.8;

/// Minimum probe margin for conservative neighbour effects.
const PUSH_SLACK: f64 = 3.0 * PUSH_SPEED;

// Larger regions retain the conservative contact-write fallback.
const MAX_CONTACT_SECTIONS: i64 = 64;
const MAX_CONTACT_BLOCKS: usize = 4096;

// Cell operations and candidate visits allowed in each planning phase.
// Scales linearly with entity count so large spread-out worlds stay parallel,
// while dense cramming pits still bail cleanly to serial execution.
const MIN_PLANNING_WORK: usize = 262_144;
const PLANNING_WORK_PER_NODE: usize = 256;
const MAX_PLANNING_WORK: usize = 8_388_608;

struct PlanningBudget {
    remaining: usize,
}

impl Default for PlanningBudget {
    fn default() -> Self {
        Self::for_nodes(0)
    }
}

impl PlanningBudget {
    fn for_nodes(node_count: usize) -> Self {
        Self {
            remaining: node_count
                .saturating_mul(PLANNING_WORK_PER_NODE)
                .clamp(MIN_PLANNING_WORK, MAX_PLANNING_WORK),
        }
    }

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
        || plugins.has_handlers::<FarmlandTrampleEvent>()
        || plugins.has_handlers::<EntityChangeBlockEvent>()
        || plugins.has_handlers::<StriderTemperatureChangeEvent>()
        || plugins.has_handlers::<EntityPoseChangeEvent>()
        || plugins.has_handlers::<EntityKnockbackEvent>()
        || plugins.has_handlers::<EntityKnockbackByEntityEvent>()
        || plugins.has_handlers::<EntitySpawnEvent>()
        || plugins.has_handlers::<crate::plugin::api::events::entity::entity_shoot_bow::EntityShootBowEvent>()
        || plugins.has_handlers::<GenericGameEvent>()
        || plugins.has_handlers::<PacketSentEvent>()
        // Every vehicle tick, and a minecart picking up a mob.
        || plugins.has_handlers::<VehicleUpdateEvent>()
        || plugins.has_handlers::<VehicleDamageEvent>()
        || plugins.has_handlers::<EntityMountEvent>()
        || plugins.has_handlers::<EntityDismountEvent>()
        || plugins.has_handlers::<VehicleEnterEvent>()
        || plugins.has_handlers::<crate::plugin::api::events::vehicle::vehicle_exit::VehicleExitEvent>()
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
    pub can_knock_back: bool,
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
                    if !contact_section_may_change_blocks_cached(world, x, y, z) {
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
    if block.has_built_in_tag(&tag::Block::MINECRAFT_PRESSURE_PLATES) {
        return true;
    }
    block.id == Block::DETECTOR_RAIL.id
        || block.id == Block::TRIPWIRE.id
        || block.id == Block::REDSTONE_ORE.id
        || block.id == Block::DEEPSLATE_REDSTONE_ORE.id
        || block.id == Block::BIG_DRIPLEAF.id
        || block.id == Block::TURTLE_EGG.id
        || block.id == Block::POWDER_SNOW.id
        || block.id == Block::SCULK_SHRIEKER.id
        || block.id == Block::SCULK_SENSOR.id
        || block.id == Block::CALIBRATED_SCULK_SENSOR.id
        || block.id == Block::LILY_PAD.id
        || block.id == Block::FARMLAND.id
        || block.id == Block::WATER_CAULDRON.id
        || block.id == Block::POWDER_SNOW_CAULDRON.id
        || block.id == Block::NETHER_PORTAL.id
        || block.id == Block::END_PORTAL.id
}

/// Describes an entity's reach before the planner accounts for other turns.
///
/// Use [`Self::of`] to ask the entity for its own bounds. If it cannot provide
/// them, the planner estimates a wider area from its movement and attributes.
pub enum EntityReach {
    Audited(AuditedReach),
    Conservative(TickReach),
}

#[derive(Clone, Copy)]
pub(crate) enum BlockWriteCheck {
    Unconditional,
    /// Contact callbacks anywhere in the reach body.
    Contact,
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
        };
        (!reach.global).then_some(reach)
    }

    #[must_use]
    pub(crate) fn block_write_check(&self, entity: &dyn EntityBase) -> BlockWriteCheck {
        match self {
            Self::Audited(audited) if !audited.changes_blocks => BlockWriteCheck::Contact,
            // Chest carts change blocks only through contact callbacks along their move. Knockback
            // before their turn isn't clamped vertically, so the whole body counts.
            Self::Conservative(reach)
                if entity.get_entity().entity_type == &EntityType::CHEST_MINECART
                    && entity.cast_any().is::<AbstractMinecart>()
                    && reach.links.is_empty() =>
            {
                let world = entity.get_entity().world.load();
                if world
                    .server
                    .upgrade()
                    .is_some_and(|server| server.plugin_manager.has_handlers::<PacketSentEvent>())
                {
                    return BlockWriteCheck::Unconditional;
                }
                BlockWriteCheck::Contact
            }
            _ => BlockWriteCheck::Unconditional,
        }
    }

    #[must_use]
    pub fn of(entity: &dyn EntityBase, config: &EntityIslandsConfig) -> Self {
        if let Some(reach) = entity.audited_reach() {
            return Self::Audited(reach);
        }
        let base = entity.get_entity();
        let mob = entity.get_mob();
        let minecart = entity.cast_any().downcast_ref::<AbstractMinecart>();
        // A cart clamps its own track and horizontal speed, so pushes before its turn can't
        // carry it sideways past this.
        let movement = base
            .velocity
            .load()
            .length()
            .max(minecart.map_or(0.0, AbstractMinecart::max_tick_travel))
            + mob.map_or(0.0, crate::entity::mob::Mob::additional_tick_movement);
        // A TNT cart set off by a push or a hit still keeps its blast inside the island.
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
        let bounding_box = base.bounding_box.load();
        let mut reach = TickReach::conservative(&bounding_box, radius, links_of(entity));
        if let Some(mob) = mob {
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
        reach.global = entity.cast_any().is::<WindChargeEntity>()
            || mob.is_some_and(crate::entity::mob::Mob::has_global_tick_reach)
            || entity
                .cast_any()
                .downcast_ref::<TNTEntity>()
                .is_some_and(TNTEntity::is_about_to_explode)
            || minecart.is_some_and(AbstractMinecart::may_explode_next_tick);
        Self::Conservative(reach)
    }
}

fn push_passengers_recursive(base: &crate::entity::Entity, links: &mut Vec<i32>) {
    let passengers = base
        .passengers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    for passenger in passengers {
        let rider = passenger.get_entity();
        links.push(rider.entity_id);
        push_passengers_recursive(rider, links);
    }
}

/// Vehicle, passengers, leash holder, owner, target and recent attackers.
#[must_use]
pub fn links_of(entity: &dyn EntityBase) -> Vec<i32> {
    let base = entity.get_entity();
    let mut links = Vec::new();
    // Only the mount root collects the full passenger tree (`O(n)` total across deep
    // mount chains instead of `O(n^2)`). Non-root riders connect upward via `get_vehicle()`.
    if base.get_vehicle().is_none() {
        push_passengers_recursive(base, &mut links);
    }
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
    tertiary: Grid,
    query: Query,
    sets: DisjointSets,
    slots: FxHashMap<i32, usize>,
    indices: Vec<usize>,
    writers: Vec<usize>,
    active: Vec<bool>,
    pending: VecDeque<usize>,
    sections: FxHashMap<(i32, i32, i32), bool>,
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
            || !self.tertiary.clear()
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
        EntityReach::Conservative(reach) => reach.global,
    }) {
        return None;
    }
    let mut budget = PlanningBudget::for_nodes(reports.len());
    budget.spend(reports.len())?;
    PlanningBuffers::with(|buffers| resolve_motion(reports, config, buffers, budget))
}

fn resolve_motion(
    reports: Vec<EntityReach>,
    config: &EntityIslandsConfig,
    buffers: &mut PlanningBuffers,
    mut budget: PlanningBudget,
) -> Option<Vec<TickReach>> {
    let pushers = &mut buffers.primary;
    pushers.allow_refine = true;
    let threats = &mut buffers.secondary;
    let melee_threats = &mut buffers.tertiary;
    let query = &mut buffers.query;
    let mut has_conservative = false;
    for report in &reports {
        if let EntityReach::Conservative(reach) = report {
            has_conservative = true;
            pushers.insert(pushers.boxes.len(), reach.body, &mut budget)?;
            threats.insert(threats.boxes.len(), reach.entities, &mut budget)?;
        }
    }
    let mut has_melee_threats = false;
    query.stamps.resize(reports.len(), 0);
    let mut reaches = Vec::with_capacity(reports.len());
    for report in reports {
        match report {
            EntityReach::Conservative(reach) => reaches.push(reach),
            EntityReach::Audited(audited) => {
                let can_knock_back = audited.can_knock_back;
                let mut count = 0;
                pushers.for_each_overlapping(query, &audited.bounding_box, &mut budget, |_| {
                    count += 1;
                })?;
                let pushes = PUSH_SPEED * count as f64;
                let knockback = if has_conservative
                    && threats.any_overlapping(
                        &grown_body(&audited, pushes + config.knockback_reach.max(PUSH_SLACK)),
                        &mut budget,
                    )? {
                    config.knockback_reach
                } else if has_melee_threats
                    && melee_threats.any_overlapping(
                        &grown_body(
                            &audited,
                            pushes + BASE_MELEE_KNOCKBACK_REACH.max(PUSH_SLACK),
                        ),
                        &mut budget,
                    )?
                {
                    BASE_MELEE_KNOCKBACK_REACH
                } else {
                    0.0
                };
                let extra = pushes + knockback;
                let reach = finish(audited, extra);
                // Travel precedes pushing and attacks. Later audited turns can only change this
                // body's velocity for the next tick, so they do not grow its current movement bound.
                pushers.insert(pushers.boxes.len(), reach.body, &mut budget)?;
                if can_knock_back {
                    // Use the attacker's resolved movement box (including pushes/knockback) + 3-block melee reach.
                    melee_threats.insert(
                        melee_threats.boxes.len(),
                        reach.body.expand_all(3.0),
                        &mut budget,
                    )?;
                    has_melee_threats = true;
                }
                reaches.push(reach);
            }
        }
    }
    Some(reaches)
}

/// Rules out block changes where contact with a block has no effect.
///
/// Another entity could change the block before contact. Keep every
/// possible chain of writes that starts with a known block change.
pub(crate) fn prune_block_writes(
    world: &World,
    reaches: &mut [TickReach],
    checks: &[BlockWriteCheck],
    passive_writes: &[(i32, PassiveBlockWrites)],
) -> Option<()> {
    if reaches.iter().any(|reach| reach.global)
        || !reaches.iter().any(|reach| reach.block_writes.is_some())
    {
        return Some(());
    }
    let mut budget = PlanningBudget::for_nodes(reaches.len());
    budget.spend(reaches.len())?;
    PlanningBuffers::with(|buffers| {
        prune_contacts(world, reaches, checks, passive_writes, buffers, budget)
    })
}

fn contact_box(body: BoundingBox) -> BoundingBox {
    let area = body.expand_towards(0.0, -1.0, 0.0);
    BoundingBox::new(
        area.min_block_pos().0.to_f64(),
        area.max_block_pos().0.to_f64() + Vector3::new(1.0, 1.0, 1.0),
    )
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

    if reaches.len() >= 128 {
        let unloads = world.level.hold_unloads();
        let can_prune: Vec<bool> = reaches
            .par_chunks(64)
            .zip(checks.par_chunks(64))
            .flat_map(|(reach_chunk, check_chunk)| {
                unloads.with_chunk_read_cache(|| {
                    let mut sections = FxHashMap::default();
                    reach_chunk
                        .iter()
                        .zip(check_chunk.iter())
                        .map(|(reach, check)| {
                            if reach.block_writes.is_none()
                                || !matches!(check, BlockWriteCheck::Contact)
                            {
                                return false;
                            }
                            let contact = contact_box(reach.body);
                            !contact_may_change_blocks(world, &contact, &mut sections)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for (slot, prunable) in can_prune.into_iter().enumerate() {
            if prunable {
                active[slot] = false;
                candidates.push(slot);
            }
        }
    } else {
        for (slot, reach) in reaches.iter().enumerate() {
            if !active[slot] {
                continue;
            }
            if !matches!(checks[slot], BlockWriteCheck::Contact) {
                continue;
            }
            let contact = contact_box(reach.body);
            if contact_may_change_blocks(world, &contact, &mut buffers.sections) {
                continue;
            }
            active[slot] = false;
            candidates.push(slot);
        }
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
    // Fast path: when no unconditional, contact-triggered, or passive block writer
    // remains, no chain can re-activate any candidate, so skip building `contacts`.
    if pending.is_empty() && passive_writes.is_empty() {
        for &slot in candidates.iter() {
            reaches[slot].block_writes = None;
        }
        return Some(());
    }
    for (candidate_idx, &slot) in candidates.iter().enumerate() {
        let contact = contact_box(reaches[slot].body);
        contacts.insert(candidate_idx, contact, &mut budget)?;
    }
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
        }
    }
    Some(())
}

pub(crate) fn area_may_change_blocks_on_contact(
    world: &World,
    area: &BoundingBox,
    sections: &mut FxHashMap<(i32, i32, i32), bool>,
) -> bool {
    contact_may_change_blocks(world, &contact_box(*area), sections)
}

fn contact_may_change_blocks(
    world: &World,
    contact: &BoundingBox,
    sections: &mut FxHashMap<(i32, i32, i32), bool>,
) -> bool {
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
        return true;
    }
    let bottom = world.dimension.min_y;
    let top = bottom + world.dimension.height;
    let min_y = (contact.min.y as i32).max(bottom);
    let max_y = ((contact.max.y - 1.0) as i32).min(top - 1);
    if min_y > max_y {
        return false;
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
        return true;
    }
    for x in min[0]..=max[0] {
        for z in min[2]..=max[2] {
            for y in min[1]..=max[1] {
                if *sections
                    .entry((x, y, z))
                    .or_insert_with(|| contact_section_may_change_blocks(world, x, y, z))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn contact_section_may_change_blocks_cached(world: &World, x: i32, y: i32, z: i32) -> bool {
    CONTACT_SECTION_CACHE.with_borrow_mut(|slot| {
        slot.as_mut().map_or_else(
            || contact_section_may_change_blocks(world, x, y, z),
            |cache| {
                *cache
                    .entry((x, y, z))
                    .or_insert_with(|| contact_section_may_change_blocks(world, x, y, z))
            },
        )
    })
}

pub(crate) fn sections_have_interactable_door(world: &World, area: &BoundingBox) -> bool {
    if [
        area.min.x, area.min.y, area.min.z, area.max.x, area.max.y, area.max.z,
    ]
    .iter()
    .any(|v| !v.is_finite())
    {
        return true;
    }
    let min = area.min_block_pos().0;
    let max = area.max_block_pos().0;
    let min_cy = get_section_cord(min.y.max(world.get_bottom_y()));
    let max_cy = get_section_cord(max.y.min(world.get_top_y()));
    for cx in get_section_cord(min.x)..=get_section_cord(max.x) {
        for cz in get_section_cord(min.z)..=get_section_cord(max.z) {
            let found = world
                .level
                .read_chunk_sync(&Vector2::new(cx, cz), |chunk| {
                    let base_cy = get_section_cord(chunk.section.min_y);
                    let blocks = chunk
                        .section
                        .block_sections
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for cy in min_cy..=max_cy {
                        let Ok(idx) = usize::try_from(cy - base_cy) else {
                            continue;
                        };
                        if blocks.get(idx).is_none_or(|palette| {
                            palette.contains_matching(|state| {
                                crate::entity::ai::brain::behavior::door::interact_with_door::is_mob_interactable_door(
                                    Block::from_state_id(state),
                                )
                            })
                        }) {
                            return true;
                        }
                    }
                    false
                })
                .unwrap_or(true);
            if found {
                return true;
            }
        }
    }
    false
}

fn contact_section_may_change_blocks(world: &World, x: i32, y: i32, z: i32) -> bool {
    world
        .level
        .read_chunk_sync(&Vector2::new(x, z), |chunk| {
            let blocks = chunk
                .section
                .block_sections
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let index = y - get_section_cord(chunk.section.min_y);
            usize::try_from(index)
                .ok()
                .and_then(|index| blocks.get(index))
                .is_none_or(|palette| {
                    palette.contains_matching(|state| {
                        let block = Block::from_state_id(state);
                        block.id == Block::END_GATEWAY.id || changes_on_contact(block)
                    })
                })
        })
        .unwrap_or(true)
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
    let mut budget = PlanningBudget::for_nodes(nodes.len() + idle_entities.len() + players.len());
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

#[expect(clippy::too_many_lines)]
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

    let mut player_grid = Grid {
        wide_only: true,
        ..Grid::default()
    };
    if players.len() > 8 {
        for (offset, (_, body)) in players.iter().enumerate() {
            player_grid.insert(offset, *body, budget)?;
        }
    }
    let query_len = first_player.max(players.len());
    if nodes.len() >= 256 {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let shared_remaining = AtomicUsize::new(budget.remaining);
        let exhausted = AtomicBool::new(false);
        let player_grid_ref = &player_grid;
        let entity_grid_ref = &*entity_grid;
        let chunk_edges: Option<Vec<Vec<(usize, usize)>>> = nodes
            .par_chunks(64)
            .enumerate()
            .map_init(
                || Query::new(query_len),
                |local_query, (chunk_idx, chunk)| {
                    if exhausted.load(Ordering::Relaxed) {
                        return None;
                    }
                    let initial = shared_remaining.load(Ordering::Relaxed);
                    let mut local_budget = PlanningBudget { remaining: initial };
                    let mut edges = Vec::with_capacity(chunk.len() * 2);
                    let base_slot = chunk_idx * 64;
                    for (offset, (_, reach)) in chunk.iter().enumerate() {
                        let slot = base_slot + offset;
                        if entity_grid_ref
                            .collect_overlapping_edges(
                                local_query,
                                slot,
                                &reach.entities,
                                &mut local_budget,
                                &mut edges,
                            )
                            .is_none()
                        {
                            exhausted.store(true, Ordering::Relaxed);
                            return None;
                        }
                        if player_grid_ref.boxes.is_empty() {
                            if local_budget.spend(players.len()).is_none() {
                                exhausted.store(true, Ordering::Relaxed);
                                return None;
                            }
                            for (p_offset, (_, body)) in players.iter().enumerate() {
                                if overlaps(&reach.players, body) {
                                    edges.push((slot, first_player + p_offset));
                                }
                            }
                        } else if player_grid_ref
                            .for_each_overlapping(
                                local_query,
                                &reach.players,
                                &mut local_budget,
                                |p_offset| {
                                    edges.push((slot, first_player + p_offset));
                                },
                            )
                            .is_none()
                        {
                            exhausted.store(true, Ordering::Relaxed);
                            return None;
                        }
                    }
                    let spent = initial - local_budget.remaining;
                    let mut cur = shared_remaining.load(Ordering::Relaxed);
                    loop {
                        let Some(next) = cur.checked_sub(spent) else {
                            exhausted.store(true, Ordering::Relaxed);
                            return None;
                        };
                        match shared_remaining.compare_exchange_weak(
                            cur,
                            next,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        ) {
                            Ok(_) => break,
                            Err(actual) => cur = actual,
                        }
                    }
                    Some(edges)
                },
            )
            .collect();
        let chunk_edges = chunk_edges?;
        budget.remaining = shared_remaining.load(Ordering::Relaxed);
        for edges in chunk_edges {
            for (a, b) in edges {
                sets.union(a, b);
            }
        }
        for (slot, (_, reach)) in nodes.iter().enumerate() {
            if !reach.links.is_empty() {
                budget.spend(reach.links.len())?;
                for link in &reach.links {
                    let other = *slots.entry(*link).or_insert_with(|| sets.push());
                    sets.union(slot, other);
                }
            }
        }
    } else {
        query.stamps.resize(query_len, 0);
        for (slot, (_, reach)) in nodes.iter().enumerate() {
            entity_grid.union_overlapping(sets, query, slot, &reach.entities, budget)?;
            if player_grid.boxes.is_empty() {
                budget.spend(players.len())?;
                for (offset, (_, body)) in players.iter().enumerate() {
                    if overlaps(&reach.players, body) {
                        sets.union(slot, first_player + offset);
                    }
                }
            } else {
                player_grid.for_each_overlapping(query, &reach.players, budget, |offset| {
                    sets.union(slot, first_player + offset);
                })?;
            }
            budget.spend(reach.links.len())?;
            for link in &reach.links {
                let other = *slots.entry(*link).or_insert_with(|| sets.push());
                sets.union(slot, other);
            }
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
    query
        .stamps
        .resize(nodes.len().max(entity_grid.boxes.len()), 0);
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
    merged: std::sync::atomic::AtomicBool,
}

/// Boxes bucketed by column. Slots are inserted in order from zero.
#[derive(Default)]
struct Grid {
    allow_refine: bool,
    wide_only: bool,
    refined: bool,

    small_cells: FxHashMap<(i32, i32), Cell>,
    cells: FxHashMap<(i32, i32), Cell>,
    wide_cells: FxHashMap<(i32, i32), Cell>,
    boxes: Vec<BoundingBox>,
}

impl Grid {
    const fn cell_size(&self) -> f64 {
        if self.allow_refine {
            CELL_SIZE
        } else {
            COARSE_CELL_SIZE
        }
    }

    fn clear(&mut self) -> bool {
        if self.wide_cells.capacity() > MAX_RETAINED_ENTRIES
            || self.cells.capacity() > MAX_RETAINED_ENTRIES
            || self.small_cells.capacity() > MAX_RETAINED_ENTRIES
            || self.boxes.capacity() > MAX_RETAINED_ENTRIES
        {
            return false;
        }
        self.wide_cells.clear();
        self.wide_only = false;
        self.allow_refine = false;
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
        if self.allow_refine
            && !self.refined
            && !self.cells.is_empty()
            && self.boxes.len() / MIN_COLUMN_DENSITY >= self.cells.len()
        {
            // Sparse grids retain the cheaper coarse-only query path.
            self.refined = true;
            self.cells.clear();
            self.wide_cells.clear();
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
        let width_x = area.max.x - area.min.x;
        let width_z = area.max.z - area.min.z;
        let medium_size = self.cell_size();
        let (cells, size) =
            if self.wide_only || width_x >= WIDE_CELL_SIZE || width_z >= WIDE_CELL_SIZE {
                (&mut self.wide_cells, WIDE_CELL_SIZE)
            } else if self.refined && width_x <= SMALL_CELL_SIZE && width_z <= SMALL_CELL_SIZE {
                (&mut self.small_cells, SMALL_CELL_SIZE)
            } else {
                (&mut self.cells, medium_size)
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
                        merged: std::sync::atomic::AtomicBool::new(false),
                    });
            }
        }
        Some(())
    }

    fn any_overlapping(&self, area: &BoundingBox, budget: &mut PlanningBudget) -> Option<bool> {
        let medium_size = self.cell_size();
        for (cells, size) in [
            (&self.small_cells, SMALL_CELL_SIZE),
            (&self.cells, medium_size),
            (&self.wide_cells, WIDE_CELL_SIZE),
        ] {
            if cells.is_empty() {
                continue;
            }
            let [xs, zs] = budget.cells(area, size)?;
            for x in xs {
                for z in zs.clone() {
                    if let Some(cell) = cells.get(&(x, z)) {
                        for &member in cell.members.as_slice() {
                            budget.spend(1)?;
                            if overlaps(area, &self.boxes[member]) {
                                return Some(true);
                            }
                        }
                    }
                }
            }
        }
        Some(false)
    }

    fn for_each_overlapping(
        &self,
        query: &mut Query,
        area: &BoundingBox,
        budget: &mut PlanningBudget,
        mut visit: impl FnMut(usize),
    ) -> Option<()> {
        let medium_size = self.cell_size();
        query.next();
        for (cells, size) in [
            (&self.small_cells, SMALL_CELL_SIZE),
            (&self.cells, medium_size),
            (&self.wide_cells, WIDE_CELL_SIZE),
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

    fn collect_overlapping_edges(
        &self,
        query: &mut Query,
        slot: usize,
        area: &BoundingBox,
        budget: &mut PlanningBudget,
        edges: &mut Vec<(usize, usize)>,
    ) -> Option<()> {
        let medium_size = self.cell_size();
        query.next();
        for (cells, size) in [
            (&self.small_cells, SMALL_CELL_SIZE),
            (&self.cells, medium_size),
            (&self.wide_cells, WIDE_CELL_SIZE),
        ] {
            if cells.is_empty() {
                continue;
            }
            let [xs, zs] = budget.cells(area, size)?;
            for x in xs {
                for z in zs.clone() {
                    let Some(cell) = cells.get(&(x, z)) else {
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
                        if cell.merged.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            budget.spend(1)?;
                            edges.push((slot, members[0]));
                        } else {
                            budget.spend(members.len())?;
                            for &member in members {
                                edges.push((slot, member));
                            }
                        }
                        continue;
                    }
                    budget.spend(members.len())?;
                    for &member in members {
                        if query.visit(member) && overlaps(area, &self.boxes[member]) {
                            edges.push((slot, member));
                        }
                    }
                }
            }
        }
        Some(())
    }

    fn union_overlapping(
        &self,
        sets: &mut DisjointSets,
        query: &mut Query,
        slot: usize,
        area: &BoundingBox,
        budget: &mut PlanningBudget,
    ) -> Option<()> {
        let medium_size = self.cell_size();
        query.next();
        for (cells, size) in [
            (&self.small_cells, SMALL_CELL_SIZE),
            (&self.cells, medium_size),
            (&self.wide_cells, WIDE_CELL_SIZE),
        ] {
            if cells.is_empty() {
                continue;
            }
            let [xs, zs] = budget.cells(area, size)?;
            for x in xs {
                for z in zs.clone() {
                    let Some(cell) = cells.get(&(x, z)) else {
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
                        if cell.merged.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            budget.spend(1)?;
                            sets.union(slot, members[0]);
                        } else {
                            budget.spend(members.len())?;
                            for &member in members {
                                sets.union(slot, member);
                            }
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
        let mut grid = Grid {
            allow_refine: true,
            ..Grid::default()
        };
        let mut query = Query::new(128);
        let mut budget = PlanningBudget::default();
        for slot in 0..128i32 {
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
        use crate::entity::{Entity, mob::witch::WitchEntity};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let witch = WitchEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::WITCH,
        ));
        assert!(witch.audited_reach().is_none());
        let config = EntityIslandsConfig::default();
        for speed in [0.0, -96.0, 96.0] {
            witch
                .get_entity()
                .velocity
                .store(Vector3::new(speed, 0.0, 0.0));
            let reaches = resolve(vec![EntityReach::of(witch.as_ref(), &config)], &config)
                .ok_or("unexpected serial fallback")?;
            let nodes = [
                (witch.get_entity().entity_id, reaches[0].clone()),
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
            can_knock_back: false,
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
            mob::{Mob, witch::WitchEntity},
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let witch = WitchEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::WITCH,
        ));
        witch
            .get_mob_entity()
            .living_entity
            .set_attribute_base(&Attributes::FOLLOW_RANGE, 2048.0);
        let config = EntityIslandsConfig::default();
        let reports = (0..40)
            .map(|_| EntityReach::of(witch.as_ref(), &config))
            .collect();
        assert!(resolve(reports, &config).is_none());
        assert_eq!(
            witch
                .get_mob_entity()
                .living_entity
                .get_attribute_value(&Attributes::FOLLOW_RANGE),
            2048.0
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn broad_queries_exhaust_the_budget_without_clipping_the_query() -> Result<(), &'static str> {
        let mut grid = Grid {
            allow_refine: true,
            ..Grid::default()
        };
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

    #[tokio::test]
    async fn chest_cart_writes_only_bridge_elevated_readers_when_a_contact_block_is_near()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::Entity;
        use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
        // The cart's contact area is its whole body, which spans the neighbouring chunks.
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
        let partitioned = |reaches: &[TickReach]| {
            let nodes: Vec<_> = reaches
                .iter()
                .cloned()
                .enumerate()
                .map(|(id, reach)| (id as i32, reach))
                .collect();
            islands(&nodes, &[], &[])
        };
        assert_eq!(partitioned(&original), [vec![0, 1]]);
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
        assert_eq!(partitioned(&reaches), [vec![0], vec![1]]);
        assert_box(&reaches[0].body, &original[0].body);
        assert_box(&reaches[0].entities, &original[0].entities);
        assert_box(&reaches[0].block_reads, &original[0].block_reads);

        chunk.set_block_absolute_y(8, 39, 8, Block::DETECTOR_RAIL.default_state.id);
        let mut reaches = original.clone();
        prune(&mut reaches)?;
        assert_eq!(partitioned(&reaches), [vec![0, 1]]);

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
}
