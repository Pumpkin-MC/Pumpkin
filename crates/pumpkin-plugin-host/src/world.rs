use crate::{
    HostContext, HostResult,
    common::{BlockPos, EntityPose, Position},
    uuid::Uuid,
    world_blocks::{
        Block, BlockFlags, BlockState, BoundingBox, to_block, to_block_state, to_bounding_box,
    },
    world_chunks::{GeneratorPhases, OverlayPhases},
};
use pumpkin_core::{
    block::entities::{
        BlockEntity, banner::BannerBlockEntity, barrel::BarrelBlockEntity,
        beacon::BeaconBlockEntity, bed::BedBlockEntity, beehive::BeehiveBlockEntity,
        bell::BellBlockEntity, blasting_furnace::BlastingFurnaceBlockEntity,
        brewing_stand::BrewingStandBlockEntity, brushable_block::BrushableBlockBlockEntity,
        calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity, campfire::CampfireBlockEntity,
        chest::ChestBlockEntity, chiseled_bookshelf::ChiseledBookshelfBlockEntity,
        command_block::CommandBlockEntity, comparator::ComparatorBlockEntity,
        conduit::ConduitBlockEntity, copper_golem_statue::CopperGolemStatueBlockEntity,
        crafter::CrafterBlockEntity, creaking_heart::CreakingHeartBlockEntity,
        daylight_detector::DaylightDetectorBlockEntity, decorated_pot::DecoratedPotBlockEntity,
        dispenser::DispenserBlockEntity, dropper::DropperBlockEntity,
        enchanting_table::EnchantingTableBlockEntity, end_gateway::EndGatewayBlockEntity,
        end_portal::EndPortalBlockEntity, ender_chest::EnderChestBlockEntity,
        furnace::FurnaceBlockEntity, hanging_sign::HangingSignBlockEntity,
        hopper::HopperBlockEntity, jigsaw_block::JigsawBlockEntity, jukebox::JukeboxBlockEntity,
        lectern::LecternBlockEntity, map::MapBlockEntity, mob_spawner::MobSpawnerBlockEntity,
        piston::PistonBlockEntity, potent_sulfur::PotentSulfurBlockEntity,
        sculk_catalyst::SculkCatalystBlockEntity, sculk_sensor::SculkSensorBlockEntity,
        sculk_shrieker::SculkShriekerBlockEntity, shelf::ShelfBlockEntity,
        shulker_box::ShulkerBoxBlockEntity, sign::SignBlockEntity, skull::SkullBlockEntity,
        smoker::SmokerBlockEntity, structure_block::StructureBlockBlockEntity,
        test_block::TestBlockBlockEntity, test_instance_block::TestInstanceBlockBlockEntity,
        trapped_chest::TrappedChestBlockEntity, trial_spawner::TrialSpawnerBlockEntity,
        vault::VaultBlockEntity,
    },
    entity::{
        Entity as CoreEntity, EntityBase,
        experience_orb::ExperienceOrbEntity,
        item::ItemEntity,
        mob::spawn::{EntitySpawnReason, finalize_spawn},
    },
    plugin::player::player_teleport::TeleportCause,
    server::Server,
    world::{World as CoreWorld, explosion::ExplosionInteraction as InternalExplosionInteraction},
};
use pumpkin_data::{
    BlockDirection as InternalBlockDirection, BlockId, BlockStateId, dimension::Dimension,
    entity::EntityType as InternalEntityType,
};
use pumpkin_macros::api;
use pumpkin_util::math::{
    boundingbox::BoundingBox as InternalBoundingBox, position::BlockPos as InternalBlockPos,
    vector2::Vector2, vector3::Vector3,
};
use pumpkin_world::{
    chunk::{ChunkHeightmapType, io::Dirtiable},
    generation::generator::{
        CustomChunkGenerator, HybridChunkGenerator, VanillaGenerator, WorldGenerator,
    },
};
use ref_cast::RefCast;
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Weak, atomic::Ordering},
};

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &[
    "block-entity.block-entity",
    "block-entity.command-block-entity",
    "attributes.modifier-operation",
];

#[api(resource = "world")]
pub type Entity = Arc<dyn EntityBase>;
#[api(resource = "world")]
pub type LivingEntity = Arc<dyn EntityBase>;
#[api(resource = "world")]
pub type Mob = Arc<dyn EntityBase>;
#[api(resource = "world")]
pub type World = Arc<CoreWorld>;
#[api(resource = "world")]
pub type Chunk = crate::world_chunks::Chunk;
#[api(resource = "world")]
pub type WorldBorder = Arc<CoreWorld>;
#[api(resource = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(resource = "scoreboard")]
pub type Scoreboard = crate::scoreboard::ScoreboardProvider;
#[api(resource = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;

#[api(import = "common", name = "nbt-tree")]
pub type NbtInput = crate::item_stack::NbtInput;
#[api(import = "common", name = "nbt-tree")]
pub type NbtOutput = crate::item_stack::NbtOutput;

#[api(import = "particles", name = "particle")]
pub type Particle = HostResult<pumpkin_data::particle::Particle, String>;
#[api(import = "sounds", name = "sound")]
pub type Sound = HostResult<pumpkin_data::sound::Sound, String>;
#[api(import = "sounds")]
pub type SoundCategory = pumpkin_data::sound::SoundCategory;
#[api(import = "entity-types", name = "entity-type")]
pub type EntityType = EntityTypeIndex;
#[api(import = "biomes", name = "biome")]
pub type Biome = BiomeIndex;
#[api(import = "game-rules", name = "game-rule")]
pub type GameRule = pumpkin_data::game_rules::GameRule;
#[api(import = "game-rules", name = "game-rule-value")]
pub type GameRuleValue = pumpkin_data::game_rules::GameRuleValue<i64, bool>;
#[api(import = "block-entity", mapped)]
pub type BlockEntityType = BlockEntityVariant;

/// Alphabetical index into `pumpkin_data::biome::Biome::ALL`, matching the generated WIT enum.
#[derive(Clone, Copy)]
pub struct BiomeIndex(u8);

impl BiomeIndex {
    #[must_use]
    pub const fn from_wit_index(index: u8) -> Self {
        Self(index)
    }

    #[must_use]
    pub const fn raw_index(self) -> u8 {
        self.0
    }

    pub fn from_biome(biome: &pumpkin_data::biome::Biome) -> HostResult<Self, String> {
        let name = biome
            .registry_id
            .strip_prefix("minecraft:")
            .unwrap_or(biome.registry_id);
        let index = pumpkin_data::biome::Biome::ALL
            .binary_search_by_key(&name, |b| b.registry_id)
            .map_err(|_| format!("Unknown biome: {}", biome.registry_id))?;
        Ok(Self(index as u8))
    }

    pub fn to_biome(self) -> HostResult<&'static pumpkin_data::biome::Biome, String> {
        let index = usize::from(self.0);
        pumpkin_data::biome::Biome::ALL
            .get(index)
            .copied()
            .ok_or_else(|| format!("Invalid biome index: {index}"))
    }
}

/// Alphabetical index into `pumpkin_data::entity::EntityType::ALL`, matching the generated WIT enum.
#[derive(Clone, Copy)]
pub struct EntityTypeIndex(u8);

impl EntityTypeIndex {
    #[must_use]
    pub const fn from_wit_index(index: u8) -> Self {
        Self(index)
    }

    #[must_use]
    pub const fn raw_index(self) -> u8 {
        self.0
    }

    pub fn from_name(name: &str) -> HostResult<Self, String> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        let index = InternalEntityType::ALL
            .binary_search_by_key(&name, |e| e.resource_name)
            .map_err(|_| format!("Unknown entity type: {name}"))?;
        Ok(Self(index as u8))
    }

    pub fn to_entity_type(self) -> HostResult<&'static InternalEntityType, String> {
        let index = usize::from(self.0);
        InternalEntityType::ALL
            .get(index)
            .copied()
            .ok_or_else(|| format!("Invalid entity type index: {index}"))
    }
}

/// Typed block entity downcast result for the Wasm host `BlockEntityType` adapter.
pub enum BlockEntityVariant {
    CommandBlockEntity(Arc<CommandBlockEntity>),
    SignBlockEntity(Arc<SignBlockEntity>),
    HangingSignBlockEntity(Arc<HangingSignBlockEntity>),
    JukeboxBlockEntity(Arc<JukeboxBlockEntity>),
    ChestBlockEntity(Arc<ChestBlockEntity>),
    TrappedChestBlockEntity(Arc<TrappedChestBlockEntity>),
    MobSpawnerBlockEntity(Arc<MobSpawnerBlockEntity>),
    MapBlockEntity(Arc<MapBlockEntity>),
    BannerBlockEntity(Arc<BannerBlockEntity>),
    BarrelBlockEntity(Arc<BarrelBlockEntity>),
    BeaconBlockEntity(Arc<BeaconBlockEntity>),
    BedBlockEntity(Arc<BedBlockEntity>),
    BeehiveBlockEntity(Arc<BeehiveBlockEntity>),
    BellBlockEntity(Arc<BellBlockEntity>),
    BlastingFurnaceBlockEntity(Arc<BlastingFurnaceBlockEntity>),
    BrewingStandBlockEntity(Arc<BrewingStandBlockEntity>),
    BrushableBlockBlockEntity(Arc<BrushableBlockBlockEntity>),
    CalibratedSculkSensorBlockEntity(Arc<CalibratedSculkSensorBlockEntity>),
    CampfireBlockEntity(Arc<CampfireBlockEntity>),
    ChiseledBookshelfBlockEntity(Arc<ChiseledBookshelfBlockEntity>),
    ComparatorBlockEntity(Arc<ComparatorBlockEntity>),
    ConduitBlockEntity(Arc<ConduitBlockEntity>),
    CopperGolemStatueBlockEntity(Arc<CopperGolemStatueBlockEntity>),
    CrafterBlockEntity(Arc<CrafterBlockEntity>),
    CreakingHeartBlockEntity(Arc<CreakingHeartBlockEntity>),
    DaylightDetectorBlockEntity(Arc<DaylightDetectorBlockEntity>),
    DecoratedPotBlockEntity(Arc<DecoratedPotBlockEntity>),
    DispenserBlockEntity(Arc<DispenserBlockEntity>),
    DropperBlockEntity(Arc<DropperBlockEntity>),
    EnchantingTableBlockEntity(Arc<EnchantingTableBlockEntity>),
    EndGatewayBlockEntity(Arc<EndGatewayBlockEntity>),
    EndPortalBlockEntity(Arc<EndPortalBlockEntity>),
    EnderChestBlockEntity(Arc<EnderChestBlockEntity>),
    FurnaceBlockEntity(Arc<FurnaceBlockEntity>),
    HopperBlockEntity(Arc<HopperBlockEntity>),
    JigsawBlockEntity(Arc<JigsawBlockEntity>),
    LecternBlockEntity(Arc<LecternBlockEntity>),
    PistonBlockEntity(Arc<PistonBlockEntity>),
    PotentSulfurBlockEntity(Arc<PotentSulfurBlockEntity>),
    SculkCatalystBlockEntity(Arc<SculkCatalystBlockEntity>),
    SculkSensorBlockEntity(Arc<SculkSensorBlockEntity>),
    SculkShriekerBlockEntity(Arc<SculkShriekerBlockEntity>),
    ShelfBlockEntity(Arc<ShelfBlockEntity>),
    ShulkerBoxBlockEntity(Arc<ShulkerBoxBlockEntity>),
    SkullBlockEntity(Arc<SkullBlockEntity>),
    SmokerBlockEntity(Arc<SmokerBlockEntity>),
    StructureBlockBlockEntity(Arc<StructureBlockBlockEntity>),
    TestBlockBlockEntity(Arc<TestBlockBlockEntity>),
    TestInstanceBlockBlockEntity(Arc<TestInstanceBlockBlockEntity>),
    TrialSpawnerBlockEntity(Arc<TrialSpawnerBlockEntity>),
    VaultBlockEntity(Arc<VaultBlockEntity>),
}

impl BlockEntityVariant {
    #[expect(
        unused_assignments,
        reason = "the tail of the macro output puts the Arc back into the `be` variable"
    )]
    #[must_use]
    pub fn from_entity(block_entity: Arc<dyn BlockEntity>) -> Option<Self> {
        let mut be: Arc<dyn std::any::Any + Send + Sync> = block_entity;
        macro_rules! match_be {
            ($( $internal_type:ty => $variant:ident ),* $(,)?) => {
                $(
                    match Arc::downcast::<$internal_type>(be) {
                        Ok(entity) => return Some(Self::$variant(entity)),
                        Err(entity) => be = entity,
                    }
                )*
            };
        }

        match_be! {
            CommandBlockEntity => CommandBlockEntity,
            SignBlockEntity => SignBlockEntity,
            HangingSignBlockEntity => HangingSignBlockEntity,
            JukeboxBlockEntity => JukeboxBlockEntity,
            ChestBlockEntity => ChestBlockEntity,
            TrappedChestBlockEntity => TrappedChestBlockEntity,
            MobSpawnerBlockEntity => MobSpawnerBlockEntity,
            MapBlockEntity => MapBlockEntity,
            BannerBlockEntity => BannerBlockEntity,
            BarrelBlockEntity => BarrelBlockEntity,
            BeaconBlockEntity => BeaconBlockEntity,
            BedBlockEntity => BedBlockEntity,
            BeehiveBlockEntity => BeehiveBlockEntity,
            BellBlockEntity => BellBlockEntity,
            BlastingFurnaceBlockEntity => BlastingFurnaceBlockEntity,
            BrewingStandBlockEntity => BrewingStandBlockEntity,
            BrushableBlockBlockEntity => BrushableBlockBlockEntity,
            CalibratedSculkSensorBlockEntity => CalibratedSculkSensorBlockEntity,
            CampfireBlockEntity => CampfireBlockEntity,
            ChiseledBookshelfBlockEntity => ChiseledBookshelfBlockEntity,
            ComparatorBlockEntity => ComparatorBlockEntity,
            ConduitBlockEntity => ConduitBlockEntity,
            CopperGolemStatueBlockEntity => CopperGolemStatueBlockEntity,
            CrafterBlockEntity => CrafterBlockEntity,
            CreakingHeartBlockEntity => CreakingHeartBlockEntity,
            DaylightDetectorBlockEntity => DaylightDetectorBlockEntity,
            DecoratedPotBlockEntity => DecoratedPotBlockEntity,
            DispenserBlockEntity => DispenserBlockEntity,
            DropperBlockEntity => DropperBlockEntity,
            EnchantingTableBlockEntity => EnchantingTableBlockEntity,
            EndGatewayBlockEntity => EndGatewayBlockEntity,
            EndPortalBlockEntity => EndPortalBlockEntity,
            EnderChestBlockEntity => EnderChestBlockEntity,
            FurnaceBlockEntity => FurnaceBlockEntity,
            HopperBlockEntity => HopperBlockEntity,
            JigsawBlockEntity => JigsawBlockEntity,
            LecternBlockEntity => LecternBlockEntity,
            PistonBlockEntity => PistonBlockEntity,
            PotentSulfurBlockEntity => PotentSulfurBlockEntity,
            SculkCatalystBlockEntity => SculkCatalystBlockEntity,
            SculkSensorBlockEntity => SculkSensorBlockEntity,
            SculkShriekerBlockEntity => SculkShriekerBlockEntity,
            ShelfBlockEntity => ShelfBlockEntity,
            ShulkerBoxBlockEntity => ShulkerBoxBlockEntity,
            SkullBlockEntity => SkullBlockEntity,
            SmokerBlockEntity => SmokerBlockEntity,
            StructureBlockBlockEntity => StructureBlockBlockEntity,
            TestBlockBlockEntity => TestBlockBlockEntity,
            TestInstanceBlockBlockEntity => TestInstanceBlockBlockEntity,
            TrialSpawnerBlockEntity => TrialSpawnerBlockEntity,
            VaultBlockEntity => VaultBlockEntity,
        }

        None
    }
}

/// Runtime callbacks for Wasm chunk generators and synchronous worldgen workers.
pub trait GeneratorBackend: Send + Sync {
    fn callback(
        self: Arc<Self>,
        world: &World,
        server: Arc<Server>,
        generator_id: u32,
    ) -> Arc<dyn CustomChunkGenerator>;

    fn compile(
        &self,
        bytes: &[u8],
        dimension: Dimension,
        seed: u64,
        config: Vec<u8>,
        cache_dir: Option<&Path>,
    ) -> Result<Arc<dyn CustomChunkGenerator>, String>;
}

/// Defines how an explosion interacts with blocks in the world.
#[api(mirror = "InternalExplosionInteraction")]
#[derive(Clone, Copy)]
pub enum ExplosionInteraction {
    /// No interaction with blocks.
    None,
    /// Blocks are destroyed and may drop loot.
    Block,
    /// Interaction typical for mob-caused explosions.
    Mob,
    /// Interaction typical for TNT explosions.
    Tnt,
    /// Triggers specific block behaviors.
    Trigger,
}

/// Result of a raycast operation.
#[api]
#[derive(Clone, Copy)]
pub struct RaycastResult {
    /// The block position that was hit.
    pub pos: BlockPos,
    /// The face of the block that was hit.
    pub face: BlockDirection,
}

/// Detailed result of a block ray-trace operation.
#[api]
#[derive(Clone, Copy)]
pub struct RayTraceBlockResult {
    /// The block position that was hit.
    pub pos: BlockPos,
    /// The face of the block that was hit.
    pub face: BlockDirection,
    /// The exact hit coordinates in world space.
    pub hit_pos: Position,
}

/// Result of an entity ray-trace operation.
#[api]
pub struct RayTraceEntityResult {
    /// The entity that was hit.
    pub entity: Entity,
    /// The exact hit coordinates in world space.
    pub hit_pos: Position,
    /// The distance from the ray start to the hit position.
    pub distance: f64,
}

/// World difficulty level.
#[api(mirror = "pumpkin_util::Difficulty")]
#[derive(Clone, Copy)]
pub enum WorldDifficulty {
    Peaceful,
    Easy,
    Normal,
    Hard,
}

/// Heightmap type for querying column surface heights.
#[api(mirror = "ChunkHeightmapType")]
#[derive(Clone, Copy)]
pub enum HeightmapType {
    WorldSurface,
    MotionBlocking,
    MotionBlockingNoLeaves,
}

/// Represents the configured shared spawn location for a world.
#[api]
#[derive(Clone, Copy)]
pub struct WorldSpawnLocation {
    /// The block position of the shared world spawn.
    pub pos: BlockPos,
    /// The yaw players should face when spawning here.
    pub yaw: f32,
    /// The pitch players should use when spawning here.
    pub pitch: f32,
}

/// Represents a cardinal direction or block face.
#[api(mirror = "InternalBlockDirection")]
#[derive(Clone, Copy)]
pub enum BlockDirection {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

const fn to_internal_pos(pos: BlockPos) -> InternalBlockPos {
    InternalBlockPos::new(pos.x, pos.y, pos.z)
}

const fn to_pos_tuple(v: Vector3<f64>) -> Position {
    (v.x, v.y, v.z)
}

const fn from_pos_tuple(p: Position) -> Vector3<f64> {
    Vector3::new(p.0, p.1, p.2)
}

/// Cubes only get their size and matching stats when their spawn is finalized.
fn size_cube_mob(entity: &Entity, world: &World) {
    if entity
        .get_mob()
        .is_some_and(|mob| mob.as_cube_mob().is_some())
    {
        finalize_spawn(entity, world, EntitySpawnReason::Command, None);
    }
}

fn spawn_entity_with_rotation(
    world: &World,
    entity: Entity,
    yaw: f32,
    pitch: f32,
) -> Option<Entity> {
    entity.get_entity().set_rotation(yaw, pitch);
    if !world.spawn_entity(Arc::clone(&entity)) {
        return None;
    }
    Some(entity)
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct EntityHandle(pub Entity);

impl<'a> From<&'a Entity> for &'a EntityHandle {
    fn from(entity: &'a Entity) -> Self {
        EntityHandle::ref_cast(entity)
    }
}

#[api(resource = "entity", mapped)]
impl EntityHandle {
    #[must_use]
    pub fn get_id(&self) -> u32 {
        self.0.get_entity().entity_id as u32
    }

    #[must_use]
    pub fn get_uuid(&self) -> Uuid {
        self.0.get_entity().entity_uuid.into()
    }

    pub fn get_type(&self) -> HostResult<EntityType, String> {
        EntityTypeIndex::from_name(self.0.get_entity().entity_type.resource_name)
    }

    #[must_use]
    pub fn get_position(&self) -> Position {
        to_pos_tuple(self.0.get_entity().pos.load())
    }

    #[must_use]
    pub fn get_world(&self) -> World {
        self.0.get_entity().world.load_full()
    }

    #[must_use]
    pub fn get_yaw(&self) -> f32 {
        self.0.get_entity().yaw.load()
    }

    #[must_use]
    pub fn get_pitch(&self) -> f32 {
        self.0.get_entity().pitch.load()
    }

    #[must_use]
    pub fn get_head_yaw(&self) -> f32 {
        self.0.get_entity().head_yaw.load()
    }

    /// The direction the body faces, which can lag behind the head and movement yaw.
    /// Entities that aren't living have no body rotation and return their yaw.
    /// The server does not track it for players, so it is not meaningful for them.
    #[must_use]
    pub fn get_body_yaw(&self) -> f32 {
        let base = self.0.get_entity();
        if self.0.get_living_entity().is_some() {
            base.body_yaw.load()
        } else {
            base.yaw.load()
        }
    }

    #[api(blocking)]
    pub fn teleport(&self, pos: Position, world_ref: World) -> HostResult<()> {
        self.teleport_inner(pos, None, None, world_ref)
    }

    #[api(blocking)]
    pub fn teleport_with_rotation(
        &self,
        pos: Position,
        yaw: f32,
        pitch: f32,
        world_ref: World,
    ) -> HostResult<()> {
        self.teleport_inner(pos, Some(yaw), Some(pitch), world_ref)
    }

    pub fn set_velocity(&self, velocity: Position) {
        self.0.get_entity().velocity.store(from_pos_tuple(velocity));
    }

    #[must_use]
    pub fn get_velocity(&self) -> Position {
        to_pos_tuple(self.0.get_entity().velocity.load())
    }

    #[must_use]
    pub fn get_pose(&self) -> EntityPose {
        self.0.get_entity().pose.load().into()
    }

    #[api(blocking)]
    pub fn set_pose(&self, pose: EntityPose) {
        self.0.get_entity().set_pose(pose.into());
    }

    #[must_use]
    pub fn get_name(&self) -> TextComponent {
        self.0.get_name()
    }

    pub fn set_custom_name(&self, name: TextComponent) {
        self.0.set_custom_name(name);
    }

    pub fn clear_custom_name(&self) {
        self.0.get_entity().clear_custom_name();
    }

    #[must_use]
    pub fn get_custom_name(&self) -> Option<TextComponent> {
        self.0.get_entity().custom_name.load().as_ref().clone()
    }

    pub fn set_custom_name_visible(&self, visible: bool) {
        self.0.get_entity().set_custom_name_visible(visible);
    }

    #[must_use]
    pub fn is_custom_name_visible(&self) -> bool {
        self.0
            .get_entity()
            .custom_name_visible
            .load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_invulnerable(&self) -> bool {
        self.0.get_entity().invulnerable.load(Ordering::Relaxed)
    }

    pub fn set_invulnerable(&self, invulnerable: bool) {
        self.0
            .get_entity()
            .invulnerable
            .store(invulnerable, Ordering::Relaxed);
    }

    #[must_use]
    pub fn get_fire_ticks(&self) -> i32 {
        self.0.get_entity().fire_ticks.load(Ordering::Relaxed)
    }

    pub fn set_fire_ticks(&self, ticks: i32) {
        self.0
            .get_entity()
            .fire_ticks
            .store(ticks, Ordering::Relaxed);
    }

    #[must_use]
    pub fn get_fall_distance(&self) -> f32 {
        self.0.get_entity().fall_distance.load() as f32
    }

    pub fn set_fall_distance(&self, distance: f32) {
        self.0.get_entity().fall_distance.store(f64::from(distance));
    }

    #[must_use]
    pub fn get_ticks_lived(&self) -> i32 {
        self.0.get_entity().tick_count.load(Ordering::Relaxed)
    }

    pub fn set_ticks_lived(&self, ticks: i32) {
        self.0
            .get_entity()
            .tick_count
            .store(ticks, Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_sneaking(&self) -> bool {
        self.0.get_entity().sneaking.load(Ordering::Relaxed)
    }

    pub fn set_sneaking(&self, sneaking: bool) {
        self.0.get_entity().set_sneaking(sneaking);
    }

    #[must_use]
    pub fn is_sprinting(&self) -> bool {
        self.0.get_entity().sprinting.load(Ordering::Relaxed)
    }

    pub fn set_sprinting(&self, sprinting: bool) {
        self.0.get_entity().set_sprinting(sprinting);
    }

    #[must_use]
    pub fn is_swimming(&self) -> bool {
        self.0.get_entity().swimming.load(Ordering::Relaxed)
    }

    #[api(blocking)]
    pub fn set_swimming(&self, swimming: bool) {
        self.0.get_entity().set_swimming(swimming);
    }

    #[must_use]
    pub fn is_invisible(&self) -> bool {
        self.0.get_entity().invisible.load(Ordering::Relaxed)
    }

    pub fn set_invisible(&self, invisible: bool) {
        self.0.get_entity().set_invisible(invisible);
    }

    #[must_use]
    pub fn is_glowing(&self) -> bool {
        self.0.get_entity().glowing.load(Ordering::Relaxed)
    }

    pub fn set_glowing(&self, glowing: bool) {
        self.0.get_entity().set_glowing(glowing);
    }

    #[must_use]
    pub fn is_fall_flying(&self) -> bool {
        self.0.get_entity().fall_flying.load(Ordering::Relaxed)
    }

    pub fn set_fall_flying(&self, fall_flying: bool) {
        self.0.get_entity().set_fall_flying(fall_flying);
    }

    #[must_use]
    pub fn is_silent(&self) -> bool {
        self.0.get_entity().is_silent()
    }

    pub fn set_silent(&self, silent: bool) {
        self.0.get_entity().set_silent(silent);
    }

    #[must_use]
    pub fn has_gravity(&self) -> bool {
        !self.0.get_entity().has_no_gravity()
    }

    pub fn set_has_gravity(&self, gravity: bool) {
        self.0.get_entity().set_has_no_gravity(!gravity);
    }

    #[must_use]
    pub fn get_width(&self) -> f32 {
        self.0.get_entity().entity_dimension.load().width
    }

    #[must_use]
    pub fn get_height(&self) -> f32 {
        self.0.get_entity().entity_dimension.load().height
    }

    pub fn set_rotation(&self, yaw: f32, pitch: f32) {
        self.0.get_entity().set_rotation(yaw, pitch);
    }

    #[must_use]
    pub fn is_on_ground(&self) -> bool {
        self.0.get_entity().on_ground.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_on_fire(&self) -> bool {
        self.0.get_entity().fire_ticks.load(Ordering::Relaxed) > 0
    }

    pub fn set_on_fire(&self, on_fire: bool) {
        self.0.get_entity().set_on_fire(on_fire);
    }

    #[must_use]
    pub fn has_visual_fire(&self) -> bool {
        self.0.get_entity().has_visual_fire.load(Ordering::Relaxed)
    }

    pub fn set_visual_fire(&self, visual_fire: bool) {
        self.0.get_entity().set_on_fire(visual_fire);
    }

    #[must_use]
    pub fn get_portal_cooldown(&self) -> u32 {
        self.0.get_entity().portal_cooldown.load(Ordering::Relaxed)
    }

    pub fn set_portal_cooldown(&self, cooldown: u32) {
        self.0
            .get_entity()
            .portal_cooldown
            .store(cooldown, Ordering::Relaxed);
    }

    #[must_use]
    pub fn get_remaining_air(&self) -> i32 {
        self.0.get_player().map_or(0, |player| {
            player.breath_manager.air_supply.load(Ordering::Relaxed)
        })
    }

    pub fn set_remaining_air(&self, air: i32) {
        if let Some(player) = self.0.get_player() {
            player
                .breath_manager
                .air_supply
                .store(air, Ordering::Relaxed);
            player.breath_manager.send_air_supply(player);
        }
    }

    #[must_use]
    pub const fn get_max_air(&self) -> i32 {
        pumpkin_core::entity::breath::MAX_AIR
    }

    #[must_use]
    pub fn get_eye_height(&self) -> f32 {
        self.0.get_entity().entity_dimension.load().eye_height
    }

    #[must_use]
    pub fn get_eye_position(&self) -> Position {
        to_pos_tuple(self.0.get_eye_pos())
    }

    #[must_use]
    pub fn get_nearby_entities(&self, x: f64, y: f64, z: f64) -> Vec<Entity> {
        let pos = self.0.get_entity().pos.load();
        let box_range = InternalBoundingBox::new(
            Vector3::new(pos.x - x, pos.y - y, pos.z - z),
            Vector3::new(pos.x + x, pos.y + y, pos.z + z),
        );
        let world = self.0.get_entity().world.load_full();
        let mut added = HashSet::from([self.0.get_entity().entity_id]);

        let mut result = Vec::new();
        for e in world.get_entities_at_box(&box_range) {
            if added.insert(e.get_entity().entity_id) {
                result.push(e);
            }
        }
        for player in world.get_players_at_box(&box_range) {
            let player: Entity = player;
            if added.insert(player.get_entity().entity_id) {
                result.push(player);
            }
        }
        result
    }

    #[must_use]
    pub fn get_vehicle(&self) -> Option<Entity> {
        self.0.get_entity().get_vehicle()
    }

    #[api(blocking)]
    pub fn set_vehicle(&self, vehicle: Option<Entity>) {
        if let Some(current_vehicle) = self.0.get_entity().get_vehicle() {
            current_vehicle
                .get_entity()
                .remove_passenger(self.0.get_entity().entity_id);
        }
        if let Some(vehicle) = vehicle {
            vehicle
                .get_entity()
                .add_passenger(Arc::clone(&vehicle), Arc::clone(&self.0));
        }
    }

    #[must_use]
    pub fn get_passengers(&self) -> Vec<Entity> {
        let passengers = self
            .0
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        passengers.iter().map(Arc::clone).collect()
    }

    #[api(blocking)]
    pub fn add_passenger(&self, passenger: Entity) {
        self.0
            .get_entity()
            .add_passenger(Arc::clone(&self.0), passenger);
    }

    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn remove_passenger(&self, passenger: Entity) {
        let passenger_id = passenger.get_entity().entity_id;
        self.0.get_entity().remove_passenger(passenger_id);
    }

    #[api(blocking)]
    pub fn eject_passengers(&self) {
        let passenger_ids: Vec<i32> = self
            .0
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|passenger| passenger.get_entity().entity_id)
            .collect();
        for passenger_id in passenger_ids {
            self.0.get_entity().remove_passenger(passenger_id);
        }
    }

    #[must_use]
    pub fn get_bounding_box(&self) -> BoundingBox {
        to_bounding_box(self.0.get_entity().bounding_box.load())
    }

    #[must_use]
    pub fn is_in_water(&self) -> bool {
        self.0.get_entity().touching_water.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_in_lava(&self) -> bool {
        self.0.get_entity().touching_lava.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_in_water_or_rain(&self) -> bool {
        self.0.get_entity().is_in_water_or_rain()
    }

    /// Returns whether this entity is still valid (alive and not removed from the world).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.0.get_entity().is_alive()
            && self
                .0
                .get_living_entity()
                .is_none_or(|l| !l.dead.load(Ordering::Relaxed))
    }

    /// Returns whether this entity has died or been removed from the world.
    #[must_use]
    pub fn is_dead(&self) -> bool {
        self.0.get_entity().is_removed()
            || self
                .0
                .get_living_entity()
                .is_some_and(|l| l.dead.load(Ordering::Relaxed))
    }

    /// Returns the number of ticks this entity has been frozen in powder snow (0 to 140).
    #[must_use]
    pub fn get_freeze_ticks(&self) -> i32 {
        self.0.get_entity().get_frozen_ticks()
    }

    /// Sets the number of ticks this entity has been frozen in powder snow (0 to 140).
    pub fn set_freeze_ticks(&self, ticks: i32) {
        self.0.get_entity().set_frozen_ticks(ticks);
    }

    /// Returns the maximum number of freeze ticks before this entity is fully frozen (140).
    #[must_use]
    pub const fn get_max_freeze_ticks(&self) -> i32 {
        CoreEntity::MAX_FROZEN_TICKS
    }

    /// Returns whether this entity is currently fully frozen (`freeze-ticks >= max-freeze-ticks`).
    #[must_use]
    pub fn is_frozen(&self) -> bool {
        self.0.get_entity().get_frozen_ticks() >= CoreEntity::MAX_FROZEN_TICKS
    }

    /// Adds a scoreboard tag to this entity (`/tag` parity). Returns false if already present or at capacity.
    #[must_use]
    pub fn add_scoreboard_tag(&self, tag: &str) -> bool {
        self.0.get_entity().add_scoreboard_tag(tag)
    }

    /// Removes a scoreboard tag from this entity. Returns false if the tag was not present.
    #[must_use]
    pub fn remove_scoreboard_tag(&self, tag: &str) -> bool {
        self.0.get_entity().remove_scoreboard_tag(tag)
    }

    /// Returns all scoreboard tags attached to this entity.
    #[must_use]
    pub fn get_scoreboard_tags(&self) -> Vec<String> {
        let tags = self
            .0
            .get_entity()
            .scoreboard_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tags.iter().cloned().collect()
    }

    /// Returns whether this entity carries the specified scoreboard tag.
    #[must_use]
    pub fn has_scoreboard_tag(&self, tag: &str) -> bool {
        let tags = self
            .0
            .get_entity()
            .scoreboard_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tags.contains(tag)
    }

    pub fn remove(&self) {
        self.0.get_entity().remove();
    }

    /// Performs a raycast from the entity's eye position in its looking direction.
    #[must_use]
    pub fn raycast(&self, max_distance: f64, fluid_handling: bool) -> Option<RaycastResult> {
        let start = self.0.get_eye_pos();
        let direction = self.0.get_looking_vector();
        let end = start + direction * max_distance;
        let world = self.0.get_entity().world.load_full();

        world
            .ray_trace_block(start, end, fluid_handling)
            .map(|(pos, face, _)| RaycastResult {
                pos: BlockPos {
                    x: pos.0.x,
                    y: pos.0.y,
                    z: pos.0.z,
                },
                face: face.into(),
            })
    }

    /// Performs a ray-trace from the entity's eye position in its looking direction to find the targeted block.
    #[must_use]
    pub fn ray_trace_block(
        &self,
        max_distance: f64,
        include_fluids: bool,
    ) -> Option<RayTraceBlockResult> {
        let start = self.0.get_eye_pos();
        let direction = self.0.get_looking_vector();
        let end = start + direction * max_distance;
        let world = self.0.get_entity().world.load_full();

        world
            .ray_trace_block(start, end, include_fluids)
            .map(|(pos, face, hit_pos)| RayTraceBlockResult {
                pos: BlockPos {
                    x: pos.0.x,
                    y: pos.0.y,
                    z: pos.0.z,
                },
                face: face.into(),
                hit_pos: to_pos_tuple(hit_pos),
            })
    }

    /// Performs a ray-trace from the entity's eye position in its looking direction to find the targeted entity.
    #[must_use]
    pub fn ray_trace_entity(&self, max_distance: f64) -> Option<RayTraceEntityResult> {
        let start = self.0.get_eye_pos();
        let direction = self.0.get_looking_vector();
        let end = start + direction * max_distance;
        let world = self.0.get_entity().world.load_full();
        let self_id = self.0.get_entity().entity_id;

        for (hit_entity, hit_pos, distance) in world.ray_trace_entities(start, end) {
            if hit_entity.get_entity().entity_id != self_id {
                return Some(RayTraceEntityResult {
                    entity: hit_entity,
                    hit_pos: to_pos_tuple(hit_pos),
                    distance,
                });
            }
        }
        None
    }

    /// Returns the entity currently targeted in the looking direction within the specified distance.
    #[must_use]
    pub fn get_target_entity(&self, max_distance: f64) -> Option<Entity> {
        self.ray_trace_entity(max_distance).map(|r| r.entity)
    }

    /// Sets a namespaced custom data value on this entity.
    pub fn set_custom_data(
        &self,
        namespace: &str,
        key: &str,
        value: NbtInput,
    ) -> HostResult<(), String> {
        let tag = value?;
        self.0.get_entity().set_custom_data(namespace, key, tag);
        Ok(())
    }

    /// Returns a namespaced custom data value from this entity, if set.
    #[must_use]
    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<NbtOutput> {
        self.0.get_entity().get_custom_data(namespace, key)
    }

    /// Removes a namespaced custom data value from this entity.
    pub fn remove_custom_data(&self, namespace: &str, key: &str) {
        self.0.get_entity().remove_custom_data(namespace, key);
    }

    /// Returns whether this entity has a namespaced custom data value.
    #[must_use]
    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.0.get_entity().has_custom_data(namespace, key)
    }

    /// Returns this entity as a living-entity if it has health and attributes, or none otherwise.
    #[must_use]
    pub fn as_living(&self) -> Option<LivingEntity> {
        self.0.get_living_entity().map(|_| Arc::clone(&self.0))
    }

    /// Returns this entity as a mob if it is an AI-driven mob entity, or none otherwise.
    #[must_use]
    pub fn as_mob(&self) -> Option<Mob> {
        self.0.get_mob().map(|_| Arc::clone(&self.0))
    }

    /// Returns whether this entity is a living entity.
    #[must_use]
    pub fn is_living(&self) -> bool {
        self.0.get_living_entity().is_some()
    }

    /// Returns whether this entity is an AI-driven mob.
    #[must_use]
    pub fn is_mob(&self) -> bool {
        self.0.get_mob().is_some()
    }

    /// If this entity is a dropped item entity, returns a copy of its item stack.
    #[must_use]
    pub fn get_item_stack(&self) -> Option<ItemStack> {
        let item_entity = self.0.get_item_entity()?;
        let stack = item_entity
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        (!stack.is_empty()).then(|| Arc::new(tokio::sync::Mutex::new(stack)))
    }

    /// If this entity is a dropped item entity, updates its item stack and syncs it to clients.
    pub async fn set_item_stack(&self, item: ItemStack) -> bool {
        let stack = item.lock().await.clone();
        let Some(item_entity) = self.0.get_item_entity() else {
            return false;
        };
        *item_entity
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        self.0.init_data_tracker();
        true
    }

    /// If this entity is a dropped item entity, returns its remaining pickup delay in ticks.
    #[must_use]
    pub fn get_pickup_delay(&self) -> Option<u32> {
        self.0
            .get_item_entity()
            .map(|item_entity| u32::from(item_entity.get_pickup_delay()))
    }

    /// If this entity is a dropped item entity, sets its pickup delay in ticks.
    #[must_use]
    pub fn set_pickup_delay(&self, ticks: u8) -> bool {
        self.0.get_item_entity().is_some_and(|item_entity| {
            item_entity.set_pickup_delay(ticks);
            true
        })
    }
}

impl EntityHandle {
    fn teleport_inner(
        &self,
        pos: Position,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: World,
    ) -> HostResult<()> {
        if self.0.get_player().is_none() && !Arc::ptr_eq(&self.0.get_entity().world.load(), &world)
        {
            return Err("Cross-world teleport is not supported for non-player entities");
        }
        self.0.teleport_with_cause(
            from_pos_tuple(pos),
            yaw,
            pitch,
            world,
            TeleportCause::Plugin,
        );
        Ok(())
    }
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct WorldHandle(pub World);

impl<'a> From<&'a World> for &'a WorldHandle {
    fn from(world: &'a World) -> Self {
        WorldHandle::ref_cast(world)
    }
}

/// Represents a Minecraft world (dimension).
#[api(resource = "world", mapped)]
impl WorldHandle {
    /// Returns the unique identifier of this world.
    #[must_use]
    pub fn get_id(&self) -> String {
        self.0.get_world_name().to_string()
    }

    /// Returns the unique UUID of this world.
    #[must_use]
    pub fn get_uuid(&self) -> Uuid {
        self.0.uuid.into()
    }

    /// Returns the world generation seed of this world.
    #[must_use]
    pub fn get_seed(&self) -> i64 {
        self.0.level.seed.0 as i64
    }

    /// Gets the world border associated with this world (alias for get-world-border).
    #[must_use]
    pub fn get_border(&self) -> WorldBorder {
        self.get_world_border()
    }

    /// Gets the world border associated with this world.
    #[must_use]
    pub fn get_world_border(&self) -> WorldBorder {
        Arc::clone(&self.0)
    }

    /// Gets the chunk at the specified chunk coordinates.
    #[must_use]
    pub fn get_chunk(&self, x: i32, z: i32) -> Option<Chunk> {
        let pos = Vector2::new(x, z);
        self.0
            .level
            .loaded_chunks
            .get(&pos)
            .map(|c| (Arc::clone(&self.0), Arc::downgrade(c.value())))
    }

    /// Returns all currently loaded chunks in this world.
    #[must_use]
    pub fn get_loaded_chunks(&self) -> Vec<Chunk> {
        self.0
            .level
            .loaded_chunks
            .iter()
            .map(|entry| (Arc::clone(&self.0), Arc::downgrade(entry.value())))
            .collect()
    }

    /// Returns the number of currently loaded chunks in this world.
    #[must_use]
    pub fn get_loaded_chunk_count(&self) -> u32 {
        self.0.level.loaded_chunk_count() as u32
    }

    /// Returns whether the chunk at the specified chunk coordinates is currently loaded.
    #[must_use]
    pub fn is_chunk_loaded(&self, x: i32, z: i32) -> bool {
        self.0.level.is_chunk_loaded(&Vector2::new(x, z))
    }

    /// Returns whether the chunk at the specified chunk coordinates has already been generated on disk or in memory.
    pub async fn is_chunk_generated(&self, x: i32, z: i32) -> bool {
        self.0.level.is_chunk_generated(Vector2::new(x, z)).await
    }

    /// Asynchronously loads the chunk at the specified coordinates from disk, or generates it if `generate` is true.
    /// Returns `none` if `generate` is false and the chunk has not been generated yet.
    pub async fn load_chunk(&self, x: i32, z: i32, generate: bool) -> Option<Chunk> {
        let pos = Vector2::new(x, z);
        if !generate && !self.0.level.is_chunk_generated(pos).await {
            return None;
        }
        let chunk = self.0.level.try_get_or_fetch_chunk(pos, Arc::clone).await?;
        Some((Arc::clone(&self.0), Arc::downgrade(&chunk)))
    }

    /// Asynchronously loads or generates the chunk at the specified chunk coordinates.
    pub async fn get_chunk_at_async(&self, x: i32, z: i32) -> HostResult<Chunk> {
        let pos = Vector2::new(x, z);
        let chunk = self
            .0
            .level
            .try_get_or_fetch_chunk(pos, Arc::clone)
            .await
            .ok_or("chunk could not be loaded")?;
        Ok((Arc::clone(&self.0), Arc::downgrade(&chunk)))
    }

    /// Deletes an unloaded chunk at the specified chunk coordinates from region storage on disk.
    /// Returns `false` if the chunk is currently loaded or did not exist on disk.
    pub async fn delete_chunk(&self, x: i32, z: i32) -> bool {
        self.0.level.delete_chunk(Vector2::new(x, z)).await
    }

    /// Returns whether the chunk at the specified chunk coordinates is marked as force-loaded.
    #[must_use]
    pub fn is_chunk_force_loaded(&self, x: i32, z: i32) -> bool {
        let pos = Vector2::new(x, z);
        self.0
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&pos)
    }

    /// Sets whether the chunk at the specified chunk coordinates is force-loaded.
    pub fn set_chunk_force_loaded(&self, x: i32, z: i32, forced: bool) {
        let pos = Vector2::new(x, z);
        let changed = {
            let mut forced_chunks = self
                .0
                .forced_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if forced {
                forced_chunks.insert(pos)
            } else {
                forced_chunks.remove(&pos)
            }
        };
        if changed {
            let mut loading = self
                .0
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if forced {
                loading.add_force_ticket(pos);
            } else {
                loading.remove_force_ticket(pos);
            }
            loading.send_change();
            drop(loading);
            self.0.update_active_chunks();
        }
    }

    /// Returns the coordinates `(x, z)` of all force-loaded chunks in this world.
    #[must_use]
    pub fn get_force_loaded_chunks(&self) -> Vec<(i32, i32)> {
        let forced = self
            .0
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        forced.iter().map(|pos| (pos.x, pos.y)).collect()
    }

    /// Gets the block state ID at the specified position.
    #[must_use]
    pub fn get_block_state_id(&self, pos: BlockPos) -> u16 {
        self.0.get_block_state_id(&to_internal_pos(pos)).as_u16()
    }

    /// Gets detailed block state information at the specified position.
    #[must_use]
    pub fn get_block_state(&self, pos: BlockPos) -> BlockState {
        let internal_pos = to_internal_pos(pos);
        let state = self.0.get_block_state(&internal_pos);
        to_block_state(state, Some(&internal_pos))
    }

    /// Sets the block state at the specified position.
    #[api(blocking)]
    pub fn set_block_state(
        &self,
        pos: BlockPos,
        state: u16,
        update_flags: BlockFlags,
    ) -> HostResult<()> {
        let state_id = BlockStateId::new(state).ok_or("Invalid BlockStateId")?;
        self.0
            .set_block_state(&to_internal_pos(pos), state_id, update_flags.into());
        Ok(())
    }

    /// Breaks the block at the specified position, playing break particles/sounds and optionally dropping its loot.
    #[api(blocking)]
    #[must_use]
    pub fn break_block(&self, pos: BlockPos, drop_items: bool, update_flags: BlockFlags) -> bool {
        let mut flags: pumpkin_world::world::BlockFlags = update_flags.into();
        if !drop_items {
            flags.insert(pumpkin_world::world::BlockFlags::SKIP_DROPS);
        }
        self.0
            .break_block(&to_internal_pos(pos), None, flags)
            .is_some()
    }

    /// Breaks the block at the specified position with an optional player/entity cause (`World::break_block`),
    /// firing `BlockBreakEvent` and dropping vanilla loot using the player's held tool (including Fortune and Silk Touch)
    /// unless `skip-drops` is set in `update-flags`.
    #[api(blocking)]
    #[must_use]
    pub fn break_block_as(
        &self,
        pos: BlockPos,
        cause: Option<Entity>,
        update_flags: BlockFlags,
    ) -> bool {
        let player = cause.and_then(|e| self.0.get_player_by_uuid(e.get_entity().entity_uuid));
        self.0
            .break_block(&to_internal_pos(pos), player.as_ref(), update_flags.into())
            .is_some()
    }

    /// Breaks the block at the specified position naturally and drops its vanilla loot as if mined with `tool`
    /// (respecting `tool-required`, Fortune, and Silk Touch), optionally playing break particles/sounds.
    #[api(blocking)]
    #[must_use]
    pub fn break_block_naturally(
        &self,
        pos: BlockPos,
        tool: Option<ItemStack>,
        trigger_effect: bool,
        update_flags: BlockFlags,
    ) -> bool {
        let tool_stack = tool.map(|stack| stack.blocking_lock().clone());
        self.0.break_block_naturally(
            &to_internal_pos(pos),
            tool_stack,
            trigger_effect,
            update_flags.into(),
        )
    }

    /// Calculates and returns the vanilla loot table drops for the block at the specified position as if mined with `tool`,
    /// without breaking the block or spawning item entities.
    #[api(blocking)]
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn get_block_drops(
        &self,
        pos: BlockPos,
        tool: Option<ItemStack>,
        entity: Option<Entity>,
    ) -> Vec<ItemStack> {
        let tool_stack = tool.map(|stack| stack.blocking_lock().clone());
        self.0
            .get_block_drops(&to_internal_pos(pos), tool_stack, entity.as_deref())
            .into_iter()
            .map(|stack| Arc::new(tokio::sync::Mutex::new(stack)))
            .collect()
    }

    /// Returns whether the given tool (or an empty hand if `none`) is an appropriate tool to harvest drops from the block at `pos`.
    pub async fn is_preferred_tool(&self, pos: BlockPos, tool: Option<ItemStack>) -> bool {
        let tool_stack = match tool {
            Some(stack) => Some(stack.lock().await.clone()),
            None => None,
        };
        let (block, state) = self.0.get_block_and_state(&to_internal_pos(pos));
        !state.tool_required() || tool_stack.is_some_and(|stack| stack.is_correct_for_drops(block))
    }

    /// Gets the block type at the specified position.
    #[must_use]
    pub fn get_block(&self, pos: BlockPos) -> Block {
        let state = self.0.get_block_state(&to_internal_pos(pos));
        to_block(pumpkin_data::Block::from_state_id(state.id))
    }

    /// Gets the numerical block ID at the specified position.
    #[must_use]
    pub fn get_block_id(&self, pos: BlockPos) -> u16 {
        let state = self.0.get_block_state(&to_internal_pos(pos));
        BlockId::from_state_id(state.id).as_u16()
    }

    /// Sets the block at the specified position using its default state.
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn set_block(&self, pos: BlockPos, block: Block, update_flags: BlockFlags) {
        let block_id = BlockId::new_or_air(block.id);
        let state_id = pumpkin_data::Block::from_id(block_id).default_state.id;
        self.0
            .set_block_state(&to_internal_pos(pos), state_id, update_flags.into());
    }

    /// Sets the block at the specified position by numerical block ID using its default state.
    #[api(blocking)]
    pub fn set_block_by_id(
        &self,
        pos: BlockPos,
        block_id: u16,
        update_flags: BlockFlags,
    ) -> HostResult<()> {
        let id = BlockId::new(block_id).ok_or("Invalid BlockId")?;
        let state_id = pumpkin_data::Block::from_id(id).default_state.id;
        self.0
            .set_block_state(&to_internal_pos(pos), state_id, update_flags.into());
        Ok(())
    }

    /// Sets the block at the specified position by namespaced name using its default state.
    /// Returns true if the block was recognized and set.
    #[api(blocking)]
    #[must_use]
    pub fn set_block_by_name(&self, pos: BlockPos, name: &str, update_flags: BlockFlags) -> bool {
        let Some(block) = pumpkin_data::Block::from_name(name) else {
            return false;
        };
        self.0.set_block_state(
            &to_internal_pos(pos),
            block.default_state.id,
            update_flags.into(),
        );
        true
    }

    /// Returns the current time of day in ticks.
    #[must_use]
    pub fn get_time_of_day(&self) -> u64 {
        self.0.get_time_of_day() as u64
    }

    /// Sets the current time of day in ticks.
    pub fn set_time_of_day(&self, time: u64) {
        self.0.set_time_of_day(time as i64);
    }

    /// Returns the total age of the world in ticks.
    #[must_use]
    pub fn get_world_age(&self) -> i64 {
        self.0.get_world_age()
    }

    /// Returns the dimension type (e.g., "minecraft:overworld").
    #[must_use]
    pub fn get_dimension(&self) -> String {
        self.0.dimension.minecraft_name.to_string()
    }

    /// Returns the configured shared spawn location for this world.
    #[must_use]
    pub fn get_spawn_location(&self) -> WorldSpawnLocation {
        let (pos, yaw, pitch) = self.0.get_spawn_location();
        WorldSpawnLocation {
            pos: BlockPos {
                x: pos.0.x,
                y: pos.0.y,
                z: pos.0.z,
            },
            yaw,
            pitch,
        }
    }

    /// Sets the shared spawn location for this world.
    pub fn set_spawn_location(&self, location: WorldSpawnLocation) {
        let current_info = self.0.level_info.load();
        let mut new_info = (**current_info).clone();
        new_info.spawn_dimension = self.0.dimension.minecraft_name.to_string();
        new_info.spawn_x = location.pos.x;
        new_info.spawn_y = location.pos.y;
        new_info.spawn_z = location.pos.z;
        new_info.spawn_yaw = location.yaw;
        new_info.spawn_pitch = location.pitch;
        self.0.level_info.store(Arc::new(new_info));
    }

    /// Gets the highest non-air block Y coordinate at the specified X and Z.
    #[must_use]
    pub fn get_top_block_y(&self, x: i32, z: i32) -> i32 {
        self.0.get_top_block(Vector2::new(x, z))
    }

    /// Gets the highest motion-blocking block Y coordinate.
    #[must_use]
    pub fn get_motion_blocking_height(&self, x: i32, z: i32) -> i32 {
        self.0
            .get_heightmap_height(ChunkHeightmapType::MotionBlocking, x, z)
    }

    /// Returns whether it is currently raining or snowing.
    #[must_use]
    pub fn is_raining(&self) -> bool {
        self.0.is_raining()
    }

    /// Sets whether it should be raining or snowing.
    #[api(blocking)]
    pub fn set_raining(&self, raining: bool) {
        self.0.set_raining(raining);
    }

    /// Returns whether there is currently a thunderstorm.
    #[must_use]
    pub fn is_thundering(&self) -> bool {
        self.0.is_thundering()
    }

    /// Sets whether there should be a thunderstorm.
    #[api(blocking)]
    pub fn set_thundering(&self, thundering: bool) {
        self.0.set_thundering(thundering);
    }

    /// Returns the remaining duration of the current rain/weather state in ticks.
    #[must_use]
    pub fn get_weather_duration(&self) -> i32 {
        self.0
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rain_time
    }

    /// Sets the remaining duration of the current rain/weather state in ticks.
    pub fn set_weather_duration(&self, duration: i32) {
        self.0
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rain_time = duration;
    }

    /// Returns the remaining duration of the current thunder state in ticks.
    #[must_use]
    pub fn get_thunder_duration(&self) -> i32 {
        self.0
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .thunder_time
    }

    /// Sets the remaining duration of the current thunder state in ticks.
    pub fn set_thunder_duration(&self, duration: i32) {
        self.0
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .thunder_time = duration;
    }

    /// Returns the remaining duration of clear weather in ticks.
    #[must_use]
    pub fn get_clear_weather_duration(&self) -> i32 {
        self.0
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear_weather_time
    }

    /// Sets the remaining duration of clear weather in ticks.
    pub fn set_clear_weather_duration(&self, duration: i32) {
        self.0
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear_weather_time = duration;
    }

    /// Broadcasts a system message to all players in this world.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn broadcast_system_message(&self, message: TextComponent, overlay: bool) {
        self.0.broadcast_system_message(&message, overlay);
    }

    /// Returns the scoreboard associated with this world.
    #[must_use]
    pub fn get_scoreboard(&self) -> Scoreboard {
        Scoreboard::World(Arc::clone(&self.0))
    }

    /// Plays a sound at the specified position for all players in the world.
    pub fn play_sound(
        &self,
        sound: Sound,
        category: SoundCategory,
        pos: Position,
        volume: f32,
        pitch: f32,
    ) -> HostResult<(), String> {
        let sound_data = sound?;
        self.0.play_sound_raw(
            sound_data as u16,
            category,
            &from_pos_tuple(pos),
            volume,
            pitch,
        );
        Ok(())
    }

    /// Plays a custom resource pack sound identifier at the specified position for all players in the world.
    pub fn play_custom_sound(
        &self,
        sound_name: &str,
        category: SoundCategory,
        pos: Position,
        volume: f32,
        pitch: f32,
    ) {
        self.0
            .play_custom_sound(sound_name, category, &from_pos_tuple(pos), volume, pitch);
    }

    /// Spawns particles at the specified position.
    pub fn spawn_particle(
        &self,
        particle: Particle,
        pos: Position,
        offset: Position,
        max_speed: f32,
        count: i32,
    ) -> HostResult<(), String> {
        let particle_data = particle?;
        self.0.spawn_particle(
            from_pos_tuple(pos),
            // Java `CParticle` encodes `offset` as `f32` while WIT uses `position` (`f64`).
            Vector3::new(offset.0 as f32, offset.1 as f32, offset.2 as f32),
            max_speed,
            count,
            particle_data,
        );
        Ok(())
    }

    /// Creates an explosion at the specified position.
    #[api(blocking)]
    pub fn create_explosion(
        &self,
        pos: Position,
        power: f32,
        create_fire: bool,
        interaction: ExplosionInteraction,
    ) {
        let _ = create_fire;
        self.0
            .explode(from_pos_tuple(pos), power, interaction.into());
    }

    /// Returns the sea level of this world.
    #[must_use]
    pub fn get_sea_level(&self) -> i32 {
        self.0.sea_level
    }

    /// Returns the minimum Y coordinate (bottom of the world).
    #[must_use]
    pub fn get_min_y(&self) -> i32 {
        self.0.min_y
    }

    /// Returns the maximum Y coordinate (exclusive top build limit, `min-y + height`) of this world.
    #[must_use]
    pub fn get_max_y(&self) -> i32 {
        self.0.min_y + self.0.dimension.height
    }

    /// Returns the total vertical height of this world in blocks.
    #[must_use]
    pub fn get_height(&self) -> u32 {
        self.0.dimension.height.max(0) as u32
    }

    /// Returns the logical height of this world in blocks (e.g. for chorus fruit and nether portals).
    #[must_use]
    pub fn get_logical_height(&self) -> u32 {
        self.0.dimension.logical_height.max(0) as u32
    }

    /// Returns the sky light level at the specified position.
    #[must_use]
    pub fn get_sky_light(&self, pos: BlockPos) -> u8 {
        self.0.get_sky_light_level(&to_internal_pos(pos))
    }

    /// Sets the sky light level at the specified position.
    pub fn set_sky_light(&self, pos: BlockPos, level: u8) {
        self.0.set_sky_light_level(&to_internal_pos(pos), level);
    }

    /// Returns the block light level at the specified position.
    #[must_use]
    pub fn get_block_light(&self, pos: BlockPos) -> u8 {
        self.0
            .get_block_light_level(&to_internal_pos(pos))
            .unwrap_or(0)
    }

    /// Sets the block light level at the specified position.
    pub fn set_block_light(&self, pos: BlockPos, level: u8) {
        self.0.set_block_light_level(&to_internal_pos(pos), level);
    }

    /// Returns the biome at the specified position.
    /// Custom biomes use plains for vanilla-only gameplay and enum lookups.
    pub fn get_biome(&self, pos: BlockPos) -> HostResult<Biome, String> {
        BiomeIndex::from_biome(self.0.get_biome(&to_internal_pos(pos)))
    }

    /// Returns the actual network ID, including custom biomes, when loaded.
    #[api(since = "0.2.1")]
    #[must_use]
    pub fn get_biome_raw_id(&self, pos: BlockPos) -> Option<u8> {
        self.0.level.get_rough_biome_id(&to_internal_pos(pos))
    }

    /// Sets the 4x4x4 biome cell containing the specified position (if the chunk is loaded).
    pub fn set_biome(&self, pos: BlockPos, biome: Biome) -> HostResult<(), String> {
        let internal_biome = biome.to_biome()?;
        let chunk_pos = Vector2::new(pos.x.div_euclid(16), pos.z.div_euclid(16));
        if let Some(chunk) = self.0.level.loaded_chunks.get(&chunk_pos) {
            let y_rel = pos.y - chunk.section.min_y;
            if y_rel >= 0 {
                let rel_x = (pos.x.rem_euclid(16) as usize >> 2) & 3;
                let rel_y = y_rel as usize >> 2;
                let rel_z = (pos.z.rem_euclid(16) as usize >> 2) & 3;
                chunk
                    .section
                    .set_relative_biome(rel_x, rel_y, rel_z, internal_biome.id);
                chunk.mark_dirty(true);
            }
        }
        Ok(())
    }

    /// Spawns an entity of the specified type at the given position.
    #[api(blocking)]
    pub fn spawn_entity(
        &self,
        entity_type: EntityType,
        pos: Position,
    ) -> HostResult<Entity, String> {
        let internal_type = entity_type.to_entity_type()?;
        let entity = pumpkin_core::entity::r#type::from_type(
            internal_type,
            from_pos_tuple(pos),
            &self.0,
            uuid::Uuid::new_v4(),
        );
        size_cube_mob(&entity, &self.0);
        self.0.spawn_entity(Arc::clone(&entity));
        Ok(entity)
    }

    /// Spawns a dropped item entity with the given item stack at the exact position with zero initial velocity.
    #[api(blocking)]
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn drop_item(&self, pos: Position, item: ItemStack) -> Entity {
        let stack = item.blocking_lock().clone();
        let entity = CoreEntity::new(
            Arc::clone(&self.0),
            from_pos_tuple(pos),
            &InternalEntityType::ITEM,
        );
        let item_entity: Entity = Arc::new(ItemEntity::new_with_velocity(
            entity,
            stack,
            Vector3::default(),
            ItemEntity::DEFAULT_PICKUP_DELAY,
        ));
        self.0.spawn_entity(Arc::clone(&item_entity));
        item_entity
    }

    /// Spawns a dropped item entity with natural random block-drop velocity and offset around the given position.
    #[api(blocking)]
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn drop_item_naturally(&self, pos: Position, item: ItemStack) -> Entity {
        let stack = item.blocking_lock().clone();
        let pos_vec = from_pos_tuple(pos);
        let height = f64::from(InternalEntityType::ITEM.dimension[1]) / 2.0;
        let natural_pos = Vector3::new(
            pos_vec.x + 0.5 + rand::random_range(-0.25..0.25),
            pos_vec.y + 0.5 + rand::random_range(-0.25..0.25) - height,
            pos_vec.z + 0.5 + rand::random_range(-0.25..0.25),
        );
        let entity = CoreEntity::new(Arc::clone(&self.0), natural_pos, &InternalEntityType::ITEM);
        let item_entity: Entity = Arc::new(ItemEntity::new(entity, stack));
        self.0.spawn_entity(Arc::clone(&item_entity));
        item_entity
    }

    /// Drops an item stack at the center of the given block position with natural random offset and velocity (`World::drop_stack`).
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn drop_stack(&self, pos: BlockPos, item: ItemStack) {
        let stack = item.blocking_lock().clone();
        self.0.drop_stack(&to_internal_pos(pos), stack);
    }

    /// Spawns one or more experience orbs totaling `amount` XP at the given position.
    #[api(blocking)]
    pub fn spawn_experience_orb(&self, pos: Position, amount: u32) {
        if amount == 0 {
            return;
        }
        ExperienceOrbEntity::spawn(&self.0, from_pos_tuple(pos), amount);
    }

    /// Returns a list of all entities in this world.
    #[must_use]
    pub fn get_entities(&self) -> Vec<Entity> {
        let mut entities = Vec::new();
        for player in self.0.players.load().iter() {
            entities.push(player.clone() as Entity);
        }
        for entity in self.0.entities.load().iter() {
            entities.push(entity.clone());
        }
        entities
    }

    /// Finds an entity in this world by its runtime entity ID.
    #[must_use]
    pub fn get_entity_by_id(&self, id: i32) -> Option<Entity> {
        self.0.get_entity_by_id(id)
    }

    /// Finds an entity in this world by its UUID.
    #[must_use]
    pub fn get_entity_by_uuid(&self, id: Uuid) -> Option<Entity> {
        let uuid = id.into();
        if let Some(player) = self.0.get_player_by_uuid(uuid) {
            return Some(player as Entity);
        }
        self.0.get_entity_by_uuid(uuid)
    }

    /// Returns all entities (including players) within the axis-aligned bounding box defined by `min` and `max`.
    #[must_use]
    pub fn get_entities_in_box(&self, min: Position, max: Position) -> Vec<Entity> {
        let min_vec = from_pos_tuple(min);
        let max_vec = from_pos_tuple(max);
        let aabb = InternalBoundingBox::new(
            Vector3::new(
                min_vec.x.min(max_vec.x),
                min_vec.y.min(max_vec.y),
                min_vec.z.min(max_vec.z),
            ),
            Vector3::new(
                min_vec.x.max(max_vec.x),
                min_vec.y.max(max_vec.y),
                min_vec.z.max(max_vec.z),
            ),
        );
        self.0.get_all_at_box(&aabb)
    }

    /// Spawns a lightning bolt at the specified position.
    #[api(blocking)]
    pub fn strike_lightning(&self, pos: Position, effect_only: bool) {
        self.0.strike_lightning(from_pos_tuple(pos), effect_only);
    }

    /// Performs a raycast from start position to end position to hit blocks.
    #[must_use]
    pub fn ray_trace_blocks(&self, start: Position, end: Position) -> Option<Position> {
        self.0
            .raycast(from_pos_tuple(start), from_pos_tuple(end), |pos, w| {
                !w.get_block_state(pos).is_air()
            })
            .map(|(p, _)| (f64::from(p.0.x), f64::from(p.0.y), f64::from(p.0.z)))
    }

    /// Performs a raycast from start position to end position to hit blocks, with optional fluid handling.
    #[must_use]
    pub fn ray_trace_block(
        &self,
        start: Position,
        end: Position,
        include_fluids: bool,
    ) -> Option<RayTraceBlockResult> {
        self.0
            .ray_trace_block(from_pos_tuple(start), from_pos_tuple(end), include_fluids)
            .map(|(pos, face, hit_pos)| RayTraceBlockResult {
                pos: BlockPos {
                    x: pos.0.x,
                    y: pos.0.y,
                    z: pos.0.z,
                },
                face: face.into(),
                hit_pos: to_pos_tuple(hit_pos),
            })
    }

    /// Performs a raycast from start position to end position to find the closest entity hit.
    #[must_use]
    pub fn ray_trace_entity(&self, start: Position, end: Position) -> Option<RayTraceEntityResult> {
        self.0
            .ray_trace_entity(from_pos_tuple(start), from_pos_tuple(end))
            .map(|(entity, hit_pos, distance)| RayTraceEntityResult {
                entity,
                hit_pos: to_pos_tuple(hit_pos),
                distance,
            })
    }

    /// Performs a raycast from start position to end position to find all entities hit along the ray.
    #[must_use]
    pub fn ray_trace_entities(&self, start: Position, end: Position) -> Vec<RayTraceEntityResult> {
        self.0
            .ray_trace_entities(from_pos_tuple(start), from_pos_tuple(end))
            .into_iter()
            .map(|(entity, hit_pos, distance)| RayTraceEntityResult {
                entity,
                hit_pos: to_pos_tuple(hit_pos),
                distance,
            })
            .collect()
    }

    /// Returns the block entity at the specified position, if any.
    #[must_use]
    pub fn get_block_entity(&self, pos: BlockPos) -> Option<BlockEntityType> {
        self.0
            .get_block_entity(&to_internal_pos(pos))
            .and_then(BlockEntityVariant::from_entity)
    }

    /// Returns the raw NBT bytes of the block entity at the given position, if any.
    #[must_use]
    pub fn get_block_entity_nbt(&self, pos: BlockPos) -> Option<Vec<u8>> {
        let internal_pos = to_internal_pos(pos);

        let mut nbt = if let Some(entity) = self.0.get_block_entity(&internal_pos) {
            let mut nbt = pumpkin_nbt::NbtCompound::new();
            entity.write_internal(&mut nbt);
            nbt
        } else {
            self.0
                .level
                .read_chunk_sync(&internal_pos.chunk_position(), |chunk| {
                    chunk
                        .pending_block_entities
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&internal_pos)
                        .cloned()
                })
                .flatten()?
        };

        if !nbt.child_tags.contains_key("PumpkinCustomData")
            && let Some(custom_data) = self.0.custom_block_entity_data.get(&internal_pos)
        {
            nbt.put(
                "PumpkinCustomData",
                pumpkin_nbt::tag::NbtTag::Compound(custom_data.clone()),
            );
        }

        let bytes = pumpkin_nbt::Nbt::from(nbt).write_unnamed();
        Some(bytes.to_vec())
    }

    /// Restores a block entity from raw NBT bytes at the given position.
    /// The NBT must contain a valid "id" field (e.g. "minecraft:chest").
    pub fn set_block_entity_nbt(
        &self,
        pos: BlockPos,
        nbt_data: &[u8],
    ) -> HostResult<Result<(), String>, String> {
        let internal_pos = to_internal_pos(pos);

        let mut cursor = std::io::Cursor::new(nbt_data);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        let mut nbt: pumpkin_nbt::NbtCompound = pumpkin_nbt::Nbt::read_unnamed(&mut reader)
            .map_err(|e| format!("Invalid NBT: {e}"))?
            .root_tag;

        if self
            .0
            .level
            .read_chunk_sync(&internal_pos.chunk_position(), |_| ())
            .is_none()
        {
            return Ok(Err("Chunk is not loaded".to_string()));
        }

        // Override NBT position with the caller-provided position so tile
        // entities land at the correct coordinates during schematic pastes.
        nbt.put_int("x", pos.x);
        nbt.put_int("y", pos.y);
        nbt.put_int("z", pos.z);

        let Some(block_entity) = pumpkin_core::block::entities::block_entity_from_nbt(&nbt) else {
            return Ok(Err("Unsupported or invalid block entity NBT".to_string()));
        };

        let current = self.0.get_block_entity(&internal_pos);
        // The block decides the block entity type, as in vanilla.
        if let Some(current) = &current
            && block_entity.resource_location() != current.resource_location()
        {
            return Ok(Err(format!(
                "NBT id {} does not match the block entity {} at this position",
                block_entity.resource_location(),
                current.resource_location()
            )));
        }

        // Preserve custom persistent data (e.g. Bukkit PDC) on both live and pending paths.
        if let Some(custom_data) = nbt
            .get_compound("PumpkinCustomData")
            .or_else(|| nbt.get_compound("BukkitValues"))
        {
            self.0
                .custom_block_entity_data
                .insert(internal_pos, custom_data.clone());
        } else {
            self.0.custom_block_entity_data.remove(&internal_pos);
        }

        // A loaded block entity never reads the pending NBT again, so swap in
        // a new one like `/clone` does, which also sends it to clients.
        if current.is_some() {
            // Open screens hold the old block entity's inventory, and clicks
            // there would no longer reach the block.
            self.0.close_container_screens_at(&internal_pos);
            self.0.add_block_entity(block_entity);
            // Like vanilla `BlockEntity.setChanged`, so comparators see the change.
            self.0
                .update_neighbour_for_output_signal(&internal_pos, self.0.get_block(&internal_pos));
            return Ok(Ok(()));
        }

        self.0.add_block_entity(block_entity);
        // Always persist raw caller NBT too: `add_block_entity` skips pending NBT when
        // `chunk_data_nbt()` is `None` (e.g. chests) and otherwise drops save-only fields.
        self.0.add_block_entity_nbt(internal_pos, &nbt);
        self.0.close_container_screens_at(&internal_pos);
        Ok(Ok(()))
    }

    /// Returns the name of this world (e.g. `"world"`, `"world_nether"`, `"arena_1"`).
    #[must_use]
    pub fn get_name(&self) -> String {
        self.0.get_world_name().to_string()
    }

    /// Saves all chunk data, block entities, and entities for this world to disk.
    pub async fn save(&self) -> Result<(), String> {
        self.0.save().await
    }

    /// Sets a custom chunk generator for this world using a registered generator ID.
    pub fn set_chunk_generator(&self, ctx: &HostContext<'_>, generator_id: u32) {
        let Some(backend) = ctx.generators.as_ref().and_then(Weak::upgrade) else {
            return;
        };
        let Some(server) = ctx.server.cloned() else {
            return;
        };
        let generator = backend.callback(&self.0, server, generator_id);
        self.0
            .level
            .set_world_gen(Arc::new(WorldGenerator::Custom(generator)));
    }

    /// Sets a dedicated synchronous worldgen worker module with per-phase vanilla/custom routing.
    /// It replaces the world's base generator and keeps its overlays.
    /// Chunks that are already generated keep their terrain. Chunks still generating run their
    /// remaining phases on the new worker, on top of what earlier phases wrote. Prefer
    /// `server.create-world-with-worker` for new worlds.
    #[api(blocking, since = "0.2.1")]
    pub fn set_worldgen_worker(
        &self,
        ctx: &HostContext<'_>,
        wasm_bytes: &[u8],
        config: Vec<u8>,
        phases: GeneratorPhases,
    ) -> HostResult<Result<(), String>> {
        let backend = ctx
            .generators
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or("Generator backend unavailable")?;
        let phases: pumpkin_world::generation::generator::GeneratorPhases = phases.into();
        let worker = match backend.compile(
            wasm_bytes,
            self.0.dimension.clone(),
            self.0.level.seed.0,
            config,
            ctx.cache_dir,
        ) {
            Ok(worker) => worker,
            Err(err) => return Ok(Err(err)),
        };
        // An existing world keeps its vanilla generator even when no phase uses it now, so a later
        // worker that does use it gets the world's own noise settings back.
        let vanilla = self.0.level.world_gen().vanilla().cloned().or_else(|| {
            phases.uses_vanilla().then(|| {
                Arc::new(VanillaGenerator::new_with_settings(
                    pumpkin_util::world_seed::Seed(self.0.level.seed.0),
                    self.0.dimension.clone(),
                    None,
                ))
            })
        });
        self.0.level.world_gen.rcu(|current| {
            let next = match &**current {
                WorldGenerator::Hybrid(hybrid) => {
                    hybrid.with_base(vanilla.clone(), Some(worker.clone()), phases)
                }
                _ => HybridChunkGenerator::new(vanilla.clone(), Some(worker.clone()), phases),
            };
            Arc::new(WorldGenerator::Hybrid(Box::new(next)))
        });
        Ok(Ok(()))
    }

    /// Adds a worldgen worker as an overlay and returns its ID.
    /// The world's base generator still decides every phase, including vanilla ones. Overlays
    /// run after it in the phases they pick, lowest `priority` first, ties in the order added.
    /// Their `run-vanilla` always returns false. Fails on flat worlds.
    /// Vanilla structures are placed on the base generator's terrain and biomes, not on what
    /// overlays change. Chunks that are already generated don't get the overlay. Overlays are removed when the
    /// plugin that added them unloads.
    #[api(blocking, since = "0.2.1")]
    pub fn add_worldgen_worker(
        &self,
        ctx: &HostContext<'_>,
        priority: i32,
        wasm_bytes: &[u8],
        config: Vec<u8>,
        phases: OverlayPhases,
    ) -> HostResult<Result<u32, String>> {
        let server = ctx.require_server()?;
        let Some(context) = ctx
            .name
            .and_then(|name| server.plugin_manager.active_plugin_context(name))
        else {
            return Ok(Err("the plugin is unloading".to_string()));
        };
        let backend = ctx
            .generators
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or("Generator backend unavailable")?;
        let owner = ctx.name.map(Arc::<str>::from);
        let worker = match backend.compile(
            wasm_bytes,
            self.0.dimension.clone(),
            self.0.level.seed.0,
            config,
            ctx.cache_dir,
        ) {
            Ok(worker) => worker,
            Err(err) => return Ok(Err(err)),
        };
        let phases: pumpkin_world::generation::generator::OverlayPhases = phases.into();
        let mut id = Err("flat worlds can't take worldgen overlays".to_string());
        self.0.level.world_gen.rcu(|current| {
            // Checked per attempt on this plugin instance's context, so an overlay can't land
            // after the unload's last sweep even if the same plugin name reloads meanwhile.
            if context.is_sealed() {
                id = Err("the plugin is unloading".to_string());
                return Arc::clone(current);
            }
            let Some(hybrid) = HybridChunkGenerator::from_world_generator(current) else {
                id = Err("flat worlds can't take worldgen overlays".to_string());
                return Arc::clone(current);
            };
            let (next, overlay_id) =
                hybrid.with_overlay(priority, owner.clone(), worker.clone(), phases);
            id = Ok(overlay_id);
            Arc::new(WorldGenerator::Hybrid(Box::new(next)))
        });
        // The unload sweep can run between the check above and the publish, so take the
        // overlay back out if the plugin got sealed meanwhile.
        if let Ok(overlay_id) = id
            && context.is_sealed()
        {
            self.0.level.world_gen.rcu(|current| match &**current {
                WorldGenerator::Hybrid(hybrid) => hybrid
                    .without_overlays(|overlay| {
                        overlay.id == overlay_id && Arc::ptr_eq(&overlay.generator, &worker)
                    })
                    .map_or_else(
                        || Arc::clone(current),
                        |next| Arc::new(WorldGenerator::Hybrid(Box::new(next))),
                    ),
                _ => Arc::clone(current),
            });
            return Ok(Err("the plugin is unloading".to_string()));
        }
        Ok(id)
    }

    /// Removes an overlay this plugin added with `add-worldgen-worker`.
    #[api(since = "0.2.1", blocking)]
    pub fn remove_worldgen_worker(&self, ctx: &HostContext<'_>, id: u32) -> Result<(), String> {
        let Some(owner) = ctx.name else {
            return Err(format!(
                "this plugin has no worldgen overlay {id} on this world"
            ));
        };
        let mut removed = false;
        self.0.level.world_gen.rcu(|current| {
            // A plugin can only remove its own overlays.
            let next = match &**current {
                WorldGenerator::Hybrid(hybrid) => hybrid.without_overlays(|overlay| {
                    overlay.id == id && overlay.owner.as_deref() == Some(owner)
                }),
                _ => None,
            };
            removed = next.is_some();
            next.map_or_else(
                || Arc::clone(current),
                |next| Arc::new(WorldGenerator::Hybrid(Box::new(next))),
            )
        });
        if removed {
            Ok(())
        } else {
            Err(format!(
                "this plugin has no worldgen overlay {id} on this world"
            ))
        }
    }

    /// Sets a namespaced custom data value on this world.
    pub fn set_custom_data(
        &self,
        namespace: &str,
        key: &str,
        value: NbtInput,
    ) -> HostResult<(), String> {
        let tag = value?;
        self.0.set_custom_data(namespace, key, tag);
        Ok(())
    }

    /// Returns a namespaced custom data value from this world, if set.
    #[must_use]
    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<NbtOutput> {
        self.0.get_custom_data(namespace, key)
    }

    /// Removes a namespaced custom data value from this world.
    pub fn remove_custom_data(&self, namespace: &str, key: &str) {
        self.0.remove_custom_data(namespace, key);
    }

    /// Returns whether this world has a namespaced custom data value.
    #[must_use]
    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.0.has_custom_data(namespace, key)
    }

    /// Gets the value of a game rule in this world.
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn get_game_rule(&self, rule: GameRule) -> GameRuleValue {
        self.0.get_game_rule(&rule)
    }

    /// Sets the value of a game rule in this world.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn set_game_rule(&self, rule: GameRule, value: GameRuleValue) {
        self.0.set_game_rule(&rule, value);
    }

    /// Sets the total age of the world in ticks.
    pub fn set_world_age(&self, age: i64) {
        let level_time = {
            let mut lt = self
                .0
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            lt.world_age = age.max(0);
            lt.clone()
        };
        level_time.send_time(&self.0);
    }

    /// Returns this world's difficulty level.
    #[must_use]
    pub fn get_difficulty(&self) -> WorldDifficulty {
        self.0.level_info.load().difficulty.into()
    }

    /// Sets this world's difficulty level.
    pub fn set_difficulty(&self, difficulty: WorldDifficulty) {
        self.0.set_difficulty(difficulty.into());
    }

    /// Gets the heightmap Y coordinate at `(x, z)` for the requested heightmap type.
    #[must_use]
    pub fn get_heightmap_height(&self, heightmap: HeightmapType, x: i32, z: i32) -> i32 {
        self.0.get_heightmap_height(heightmap.into(), x, z)
    }

    /// Removes the block entity at the specified position, if any.
    pub fn remove_block_entity(&self, pos: BlockPos) {
        let internal_pos = to_internal_pos(pos);
        self.0.remove_block_entity(&internal_pos);
        self.0.close_container_screens_at(&internal_pos);
    }

    /// Plays a sound with an explicit random seed for audible players in the world (Java Edition only).
    pub fn play_sound_with_seed(
        &self,
        sound: Sound,
        category: SoundCategory,
        pos: Position,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) -> HostResult<(), String> {
        let sound_data = sound?;
        let vec = from_pos_tuple(pos);
        self.0
            .play_sound_raw_with_seed(sound_data as u16, category, &vec, volume, pitch, seed);
        Ok(())
    }

    /// Spawns particles with Java `CParticle` extra data bytes and long-distance force flag (Java Edition only).
    #[expect(clippy::too_many_arguments, reason = "matches WIT signature")]
    pub fn spawn_particle_raw(
        &self,
        particle: Particle,
        force: bool,
        pos: Position,
        offset: Position,
        max_speed: f32,
        count: i32,
        data: &[u8],
    ) -> HostResult<(), String> {
        let particle_data = particle?;
        let packet = pumpkin_protocol::java::client::play::CParticle::new(
            force,
            false,
            from_pos_tuple(pos),
            // Java `CParticle` encodes `offset` as `f32` while WIT uses `position` (`f64`).
            Vector3::new(offset.0 as f32, offset.1 as f32, offset.2 as f32),
            max_speed,
            count,
            pumpkin_protocol::codec::var_int::VarInt(particle_data as i32),
            data,
        );
        self.0.broadcast_packet_all(&packet);
        Ok(())
    }

    /// Spawns an entity of the specified type at the given position and rotation using an explicit UUID.
    #[api(blocking)]
    pub fn spawn_entity_with_uuid(
        &self,
        entity_type: EntityType,
        pos: Position,
        id: Uuid,
        yaw: f32,
        pitch: f32,
    ) -> HostResult<Option<Entity>, String> {
        let internal_type = entity_type.to_entity_type()?;
        let entity = pumpkin_core::entity::r#type::from_type(
            internal_type,
            from_pos_tuple(pos),
            &self.0,
            id.into(),
        );
        size_cube_mob(&entity, &self.0);
        Ok(spawn_entity_with_rotation(&self.0, entity, yaw, pitch))
    }

    /// Spawns a dropped item entity with an explicit UUID, position, and rotation.
    #[api(blocking)]
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn spawn_item_with_uuid(
        &self,
        pos: Position,
        item: ItemStack,
        id: Uuid,
        yaw: f32,
        pitch: f32,
    ) -> Option<Entity> {
        let stack = item.blocking_lock().clone();
        let base = CoreEntity::from_uuid(
            id.into(),
            Arc::clone(&self.0),
            from_pos_tuple(pos),
            &InternalEntityType::ITEM,
        );
        let entity: Entity = Arc::new(ItemEntity::new(base, stack));
        spawn_entity_with_rotation(&self.0, entity, yaw, pitch)
    }

    /// Spawns an experience orb entity with an explicit UUID, XP value, position, and rotation.
    #[api(blocking)]
    #[must_use]
    pub fn spawn_experience_orb_with_uuid(
        &self,
        pos: Position,
        amount: u32,
        id: Uuid,
        yaw: f32,
        pitch: f32,
    ) -> Option<Entity> {
        let base = CoreEntity::from_uuid(
            id.into(),
            Arc::clone(&self.0),
            from_pos_tuple(pos),
            &InternalEntityType::EXPERIENCE_ORB,
        );
        let entity: Entity = Arc::new(ExperienceOrbEntity::new(base, amount.min(i32::MAX as u32)));
        spawn_entity_with_rotation(&self.0, entity, yaw, pitch)
    }
}
