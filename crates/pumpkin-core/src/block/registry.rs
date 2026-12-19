use crate::block::blocks::amethyst::{AmethystBlock, AmethystClusterBlock, BuddingAmethystBlock};
use crate::block::blocks::anvil::AnvilBlock;
use crate::block::blocks::banners::BannerBlock;
use crate::block::blocks::barrel::BarrelBlock;
use crate::block::blocks::barrier::BarrierBlock;
use crate::block::blocks::beacon::BeaconBlock;
use crate::block::blocks::bed::BedBlock;
use crate::block::blocks::beehive::BeehiveBlock;
use crate::block::blocks::bonemealable_feature_placer::BonemealableFeaturePlacerBlock;
use crate::block::blocks::brewing_stand::BrewingStandBlock;
use crate::block::blocks::brushable_block::BrushableBlock;
use crate::block::blocks::bubble_column::BubbleColumnBlock;
use crate::block::blocks::cake::CakeBlock;
use crate::block::blocks::campfire::CampfireBlock;
use crate::block::blocks::candle_cakes::CandleCakeBlock;
use crate::block::blocks::candles::CandleBlock;
use crate::block::blocks::carpet::{CarpetBlock, MossCarpetBlock, PaleMossCarpetBlock};
use crate::block::blocks::cartography_table::CartographyTableBlock;
use crate::block::blocks::carved_pumpkin::CarvedPumpkinBlock;
use crate::block::blocks::cauldron::CauldronBlock;
use crate::block::blocks::chests::{ChestBlock, CopperChestBlock, TrappedChestBlock};
use crate::block::blocks::chiseled_bookshelf::ChiseledBookshelfBlock;
use crate::block::blocks::command::CommandBlock;
use crate::block::blocks::composter::ComposterBlock;
use crate::block::blocks::conduit::ConduitBlock;
use crate::block::blocks::coral::coral_block::CoralBlock;
use crate::block::blocks::coral::coral_fan::CoralFanBlock;
use crate::block::blocks::coral::coral_plant::CoralPlantBlock;
use crate::block::blocks::creaking_heart::CreakingHeartBlock;
use crate::block::blocks::decorated_pot::DecoratedPotBlock;
use crate::block::blocks::dirt_path::DirtPathBlock;
use crate::block::blocks::doors::DoorBlock;
use crate::block::blocks::end_gateway::EndGatewayBlock;
use crate::block::blocks::end_portal::EndPortalBlock;
use crate::block::blocks::end_portal_frame::EndPortalFrameBlock;
use crate::block::blocks::falling::FallingBlock;
use crate::block::blocks::farmland::FarmlandBlock;
use crate::block::blocks::fence_gates::FenceGateBlock;
use crate::block::blocks::fences::FenceBlock;
use crate::block::blocks::fire::fire::FireBlock;
use crate::block::blocks::fire::soul_fire::SoulFireBlock;
use crate::block::blocks::fletching_table::FletchingTableBlock;
use crate::block::blocks::flower_pots::FlowerPotBlock;
use crate::block::blocks::furnace::FurnaceBlock;
use crate::block::blocks::glass_panes::GlassPaneBlock;
use crate::block::blocks::glazed_terracotta::GlazedTerracottaBlock;
use crate::block::blocks::grass_block::GrassBlock;
use crate::block::blocks::grindstone::GrindstoneBlock;
use crate::block::blocks::hay::HayBlock;
use crate::block::blocks::honey::HoneyBlock;
use crate::block::blocks::ice::{BrittleIceBlock, FrostedIceBlock, IceBlock};
use crate::block::blocks::infested::InfestedBlock;
use crate::block::blocks::iron_bars::IronBarsBlock;
use crate::block::blocks::jigsaw::JigsawBlock;
use crate::block::blocks::leaves::LeavesBlock;
use crate::block::blocks::light::LightBlock;
use crate::block::blocks::logs::LogBlock;
use crate::block::blocks::loom::LoomBlock;
use crate::block::blocks::magma::MagmaBlock;
use crate::block::blocks::mangrove_roots::MangroveRootsBlock;
use crate::block::blocks::mud::MudBlock;
use crate::block::blocks::nether_portal::NetherPortalBlock;
use crate::block::blocks::note::NoteBlock;
use crate::block::blocks::nylium::NyliumBlock;
use crate::block::blocks::piston::piston::PistonBlock;
use crate::block::blocks::piston::piston_extension::PistonExtensionBlock;
use crate::block::blocks::piston::piston_head::PistonHeadBlock;
use crate::block::blocks::plant::azalea::AzaleaBlock;
use crate::block::blocks::plant::bamboo::BambooBlock;
use crate::block::blocks::plant::bamboo_sapling::BambooSaplingBlock;
use crate::block::blocks::plant::big_dripleaf::BigDripleafBlock;
use crate::block::blocks::plant::big_dripleaf_stem::BigDripleafStemBlock;
use crate::block::blocks::plant::bush::BushBlock;
use crate::block::blocks::plant::cactus::CactusBlock;
use crate::block::blocks::plant::cactus_flower::CactusFlowerBlock;
use crate::block::blocks::plant::cave_vines::CaveVinesBlock;
use crate::block::blocks::plant::chorus_flower::ChorusFlowerBlock;
use crate::block::blocks::plant::chorus_plant::ChorusPlantBlock;
use crate::block::blocks::plant::cocoa::CocoaBlock;
use crate::block::blocks::plant::crop::beetroot::BeetrootBlock;
use crate::block::blocks::plant::crop::carrot::CarrotBlock;
use crate::block::blocks::plant::crop::nether_wart::NetherWartBlock;
use crate::block::blocks::plant::crop::pitcher_crop::PitcherCropBlock;
use crate::block::blocks::plant::crop::potatoes::PotatoBlock;
use crate::block::blocks::plant::crop::sweet_berry_bush::SweetBerryBushBlock;
use crate::block::blocks::plant::crop::torch_flower::TorchFlowerBlock;
use crate::block::blocks::plant::crop::wheat::WheatBlock;
use crate::block::blocks::plant::dry_vegetation::DryVegetationBlock;
use crate::block::blocks::plant::eyeblossom::EyeblossomBlock;
use crate::block::blocks::plant::flower::FlowerBlock;
use crate::block::blocks::plant::flowerbed::FlowerbedBlock;
use crate::block::blocks::plant::fungus::FungusBlock;
use crate::block::blocks::plant::hanging_roots::HangingRootsBlock;
use crate::block::blocks::plant::kelp::KelpBlock;
use crate::block::blocks::plant::leaf_litter::LeafLitterBlock;
use crate::block::blocks::plant::lily_pad::LilyPadBlock;
use crate::block::blocks::plant::mangrove_propagule::MangrovePropaguleBlock;
use crate::block::blocks::plant::mushroom_plant::MushroomPlantBlock;
use crate::block::blocks::plant::nether_sprouts::NetherSproutsBlock;
use crate::block::blocks::plant::roots::RootsBlock;
use crate::block::blocks::plant::sapling::SaplingBlock;
use crate::block::blocks::plant::sea_pickles::SeaPickleBlock;
use crate::block::blocks::plant::seagrass::SeaGrassBlock;
use crate::block::blocks::plant::shelf_mushroom::ShelfMushroomBlock;
use crate::block::blocks::plant::short_plant::ShortPlantBlock;
use crate::block::blocks::plant::small_dripleaf::SmallDripleafBlock;
use crate::block::blocks::plant::spore_blossom::SporeBlossomBlock;
use crate::block::blocks::plant::sugar_cane::SugarCaneBlock;
use crate::block::blocks::plant::tall_plant::TallPlantBlock;
use crate::block::blocks::plant::tall_seagrass::TallSeaGrassBlock;
use crate::block::blocks::plant::twisting_vines::TwistingVinesBlock;
use crate::block::blocks::plant::weeping_vines::WeepingVinesBlock;
use crate::block::blocks::plant::wither_rose::WitherRoseBlock;
use crate::block::blocks::powder_snow::PowderSnowBlock;
use crate::block::blocks::pumpkin::PumpkinBlock;
use crate::block::blocks::redstone::bell::BellBlock;
use crate::block::blocks::redstone::buttons::ButtonBlock;
use crate::block::blocks::redstone::comparator::ComparatorBlock;
use crate::block::blocks::redstone::copper_bulb::CopperBulbBlock;
use crate::block::blocks::redstone::crafter::CrafterBlock;
use crate::block::blocks::redstone::daylight_detector::DaylightDetectorBlock;
use crate::block::blocks::redstone::dispenser::DispenserBlock;
use crate::block::blocks::redstone::dropper::DropperBlock;
use crate::block::blocks::redstone::lever::LeverBlock;
use crate::block::blocks::redstone::lightning_rod::LightningRodBlock;
use crate::block::blocks::redstone::observer::ObserverBlock;
use crate::block::blocks::redstone::pressure_plate::plate::PressurePlateBlock;
use crate::block::blocks::redstone::pressure_plate::weighted::WeightedPressurePlateBlock;
use crate::block::blocks::redstone::rails::detector_rail::DetectorRailBlock;
use crate::block::blocks::redstone::rails::powered_rail::PoweredRailBlock;
use crate::block::blocks::redstone::rails::rail::RailBlock;
use crate::block::blocks::redstone::redstone_block::RedstoneBlock;
use crate::block::blocks::redstone::redstone_lamp::RedstoneLamp;
use crate::block::blocks::redstone::redstone_ore::RedstoneOreBlock;
use crate::block::blocks::redstone::redstone_torch::RedstoneTorchBlock;
use crate::block::blocks::redstone::redstone_wire::RedstoneWireBlock;
use crate::block::blocks::redstone::repeater::RepeaterBlock;
use crate::block::blocks::redstone::sculk_sensor::SculkSensorBlock;
use crate::block::blocks::redstone::target_block::TargetBlock;
use crate::block::blocks::redstone::tripwire::TripwireBlock;
use crate::block::blocks::redstone::tripwire_hook::TripwireHookBlock;
use crate::block::blocks::scaffolding::ScaffoldingBlock;
use crate::block::blocks::sculk::sculk_catalyst::SculkCatalystBlock;
use crate::block::blocks::sculk::sculk_shrieker::SculkShriekerBlock;
use crate::block::blocks::sculk::sculk_vein::MultifaceBlock;
use crate::block::blocks::shelf::ShelfBlock;
use crate::block::blocks::signs::SignBlock;
use crate::block::blocks::slabs::SlabBlock;
use crate::block::blocks::slime::SlimeBlock;
use crate::block::blocks::smithing_table::SmithingTableBlock;
use crate::block::blocks::sniffer_egg::SnifferEggBlock;
use crate::block::blocks::snow::LayeredSnowBlock;
use crate::block::blocks::soul_sand::SoulSandBlock;
use crate::block::blocks::spawner::SpawnerBlock;
use crate::block::blocks::speleothem::SpeleothemBlock;
use crate::block::blocks::sponge::{SpongeBlock, WetSpongeBlock};
use crate::block::blocks::spreading_snowy_block::{MyceliumBlock, PodzolBlock};
use crate::block::blocks::stairs::StairBlock;
use crate::block::blocks::straw_bed::StrawBedBlock;
use crate::block::blocks::structure_block::StructureBlock;
use crate::block::blocks::structure_void::StructureVoidBlock;
use crate::block::blocks::test_block::{TestBlock, TestInstanceBlock};
use crate::block::blocks::tinted_glass::TintedGlassBlock;
use crate::block::blocks::tnt::TNTBlock;
use crate::block::blocks::torches::TorchBlock;
use crate::block::blocks::trapdoor::TrapDoorBlock;
use crate::block::blocks::trial_spawner::TrialSpawnerBlock;
use crate::block::blocks::turtle_egg::TurtleEggBlock;
use crate::block::blocks::vault::VaultBlock;
use crate::block::blocks::vine::VineBlock;
use crate::block::blocks::walls::WallBlock;
use crate::block::blocks::wither_skull::WitherSkeletonSkullBlock;
use crate::block::entities::BlockEntity;
use crate::block::entities::block_entity_path;
use crate::block::fluid::lava::FlowingLava;
use crate::block::fluid::water::FlowingWater;
use crate::block::{
    BlockBehaviour, BlockHitResult, BlockMetadata, BonemealArgs, BounceOnArgs, FluidMetadata,
    GetInsideCollisionShapeArgs, GetScreenHandlerFactoryArgs, OnEntityCollisionArgs,
    OnEntityStepArgs, OnLandedUponArgs, OnProjectileHitArgs, PathComputationType,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::server::Server;
use crate::world::World;
use pumpkin_data::BlockStateId;
use pumpkin_data::block_properties::SnowLikeProperties;
use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockState};
use pumpkin_inventory::screen_handler::ScreenHandlerFactory;
use pumpkin_protocol::java::server::play::SUseItemOn;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::{BlockAccessor, BlockFlags};
use rustc_hash::FxHashMap;
use std::sync::Arc;

use super::BlockIsReplacing;
use super::blocks::plant::crop::gourds::attached_stem::AttachedStemBlock;
use super::blocks::plant::crop::gourds::stem::StemBlock;
use super::fluid::FluidBehaviour;
use super::{
    AttackArgs, BrokenArgs, CanPlaceAtArgs, CanUpdateAtArgs, EmitsRedstonePowerArgs, ExplodeArgs,
    GetRedstonePowerArgs, GetStateForNeighborUpdateArgs, NormalUseArgs, OnNeighborUpdateArgs,
    OnPlaceArgs, OnStateReplacedArgs, OnSyncedBlockEventArgs, PlacedArgs, PlayerPlacedArgs,
    PrepareArgs, UseWithItemArgs,
};
use crate::block::blocks::blast_furnace::BlastFurnaceBlock;
use crate::block::blocks::chain::ChainBlock;
use crate::block::blocks::cobweb::CobwebBlock;
use crate::block::blocks::crafting_table::CraftingTableBlock;
use crate::block::blocks::dragon_egg::DragonEggBlock;
use crate::block::blocks::dried_ghast::DriedGhastBlock;
use crate::block::blocks::enchanting_table::EnchantingTableBlock;
use crate::block::blocks::end_rod::EndRodBlock;
use crate::block::blocks::ender_chest::EnderChestBlock;
use crate::block::blocks::frogspawn::FrogspawnBlock;
use crate::block::blocks::hopper::HopperBlock;
use crate::block::blocks::huge_mushroom::HugeMushroomBlock;
use crate::block::blocks::jukebox::JukeboxBlock;
use crate::block::blocks::ladder::LadderBlock;
use crate::block::blocks::lanterns::LanternBlock;
use crate::block::blocks::lectern::LecternBlock;
use crate::block::blocks::netherrack::NetherrackBlock;
use crate::block::blocks::plant::pale_hanging_moss::PaleHangingMossBlock;
use crate::block::blocks::potent_sulfur::PotentSulfurBlock;
use crate::block::blocks::respawn_anchor::RespawnAnchorBlock;
use crate::block::blocks::rooted_dirt::RootedDirtBlock;
use crate::block::blocks::shulker_box::ShulkerBoxBlock;
use crate::block::blocks::skull_block::SkullBlock;
use crate::block::blocks::smoker::SmokerBlock;
use crate::block::blocks::stonecutter::StonecutterBlock;
use crate::block::blocks::weathering_copper::{
    CopperGolemStatueBlock, WeatheringCopperBlock, WeatheringCopperChainBlock,
    WeatheringCopperDoorBlock, WeatheringCopperGrateBlock, WeatheringCopperSlabBlock,
    WeatheringCopperStairBlock, WeatheringCopperTrapDoorBlock,
};

#[must_use]
#[expect(clippy::too_many_lines)]
pub fn default_registry() -> Arc<BlockRegistry> {
    let mut manager = BlockRegistry::default();

    // Blocks
    manager.register(AnvilBlock);
    manager.register(BeaconBlock);
    manager.register(BedBlock);
    manager.register(StrawBedBlock);
    manager.register(SaplingBlock);
    manager.register(MangrovePropaguleBlock);
    manager.register(CactusBlock);
    manager.register(ChorusFlowerBlock);
    manager.register(ChorusPlantBlock);
    manager.register(CocoaBlock);
    manager.register(CarpetBlock);
    manager.register(CarvedPumpkinBlock);
    manager.register(WitherSkeletonSkullBlock);
    manager.register(CampfireBlock);
    manager.register(MossCarpetBlock);
    manager.register(PaleMossCarpetBlock);
    manager.register(ChestBlock);
    manager.register(TrappedChestBlock);
    manager.register(CopperChestBlock);
    manager.register(EnderChestBlock);
    manager.register(CraftingTableBlock);
    manager.register(EnchantingTableBlock);
    manager.register(DirtPathBlock);
    manager.register(DoorBlock);
    manager.register(FarmlandBlock);
    manager.register(FenceGateBlock);
    manager.register(FenceBlock);
    manager.register(FlowerPotBlock);
    manager.register(FurnaceBlock);
    manager.register(BrewingStandBlock);
    manager.register(BlastFurnaceBlock);
    manager.register(SmokerBlock);
    manager.register(GlassPaneBlock);
    manager.register(GlazedTerracottaBlock);
    manager.register(HayBlock);
    manager.register(HugeMushroomBlock);
    manager.register(GrindstoneBlock);
    manager.register(IceBlock);
    manager.register(FrostedIceBlock);
    manager.register(BrittleIceBlock);
    manager.register(IronBarsBlock);
    manager.register(InfestedBlock);
    manager.register(JukeboxBlock);
    manager.register(LogBlock);
    manager.register(LeavesBlock);
    manager.register(BambooBlock);
    manager.register(BambooSaplingBlock);
    manager.register(BannerBlock);
    manager.register(SignBlock);
    manager.register(SlabBlock);
    manager.register(SlimeBlock);
    manager.register(HoneyBlock);
    manager.register(MudBlock);
    manager.register(SoulSandBlock);
    manager.register(ScaffoldingBlock);
    manager.register(LightBlock);
    manager.register(StructureVoidBlock);
    manager.register(TintedGlassBlock);
    manager.register(StairBlock);
    manager.register(StonecutterBlock);
    manager.register(LoomBlock);
    manager.register(CartographyTableBlock);
    manager.register(SmithingTableBlock);
    manager.register(FletchingTableBlock);
    manager.register(StructureBlock);
    manager.register(TestBlock);
    manager.register(TestInstanceBlock);
    manager.register(ShortPlantBlock);
    manager.register(DryVegetationBlock);
    manager.register(LilyPadBlock);
    manager.register(SugarCaneBlock);
    manager.register(VineBlock);
    manager.register(TNTBlock);
    manager.register(TrialSpawnerBlock);
    manager.register(VaultBlock);
    manager.register(DecoratedPotBlock);
    manager.register(CreakingHeartBlock);
    manager.register(DriedGhastBlock);
    manager.register(FrogspawnBlock);
    manager.register(SnifferEggBlock);
    manager.register(TurtleEggBlock);
    manager.register(BrushableBlock);
    manager.register(BushBlock);
    manager.register(FlowerBlock);
    manager.register(EyeblossomBlock);
    manager.register(PotatoBlock);
    manager.register(BeetrootBlock);
    manager.register(TorchFlowerBlock);
    manager.register(PitcherCropBlock);
    manager.register(CaveVinesBlock);
    manager.register(AzaleaBlock);
    manager.register(HangingRootsBlock);
    manager.register(PaleHangingMossBlock);
    manager.register(CarrotBlock);
    manager.register(SweetBerryBushBlock);
    manager.register(SeaGrassBlock);
    manager.register(TallSeaGrassBlock);
    manager.register(KelpBlock);
    manager.register(NetherWartBlock);
    manager.register(WheatBlock);
    manager.register(TorchBlock);
    manager.register(TrapDoorBlock);
    manager.register(MushroomPlantBlock);
    manager.register(ShelfMushroomBlock);
    manager.register(FlowerbedBlock);
    manager.register(LeafLitterBlock);
    manager.register(WallBlock);
    manager.register(RootsBlock);
    manager.register(NetherPortalBlock);
    manager.register(TallPlantBlock);
    manager.register(NoteBlock);
    manager.register(PotentSulfurBlock);
    manager.register(PowderSnowBlock);
    manager.register(SpongeBlock);
    manager.register(PumpkinBlock);
    manager.register(WetSpongeBlock);

    // Weathering copper blocks
    manager.register(CopperGolemStatueBlock);
    manager.register(WeatheringCopperBlock);
    manager.register(WeatheringCopperChainBlock);
    manager.register(WeatheringCopperDoorBlock);
    manager.register(WeatheringCopperGrateBlock);
    manager.register(WeatheringCopperSlabBlock);
    manager.register(WeatheringCopperStairBlock);
    manager.register(WeatheringCopperTrapDoorBlock);
    manager.register(CommandBlock);
    manager.register(TestBlock);
    manager.register(JigsawBlock);
    manager.register(ComposterBlock);
    manager.register(CauldronBlock);
    manager.register(BeehiveBlock);
    manager.register(PressurePlateBlock);
    manager.register(WeightedPressurePlateBlock);
    manager.register(EndGatewayBlock);
    manager.register(EndPortalBlock);
    manager.register(SpawnerBlock);
    manager.register(EndPortalFrameBlock);
    manager.register(RespawnAnchorBlock);
    manager.register(CandleBlock);
    manager.register(SeaPickleBlock);
    manager.register(CakeBlock);
    manager.register(CandleCakeBlock);
    manager.register(SkullBlock);
    manager.register(ChiseledBookshelfBlock);
    manager.register(ShelfBlock);
    manager.register(LecternBlock);
    manager.register(DragonEggBlock);
    manager.register(StemBlock);
    manager.register(AttachedStemBlock);
    manager.register(ChainBlock);
    manager.register(LanternBlock);
    manager.register(EndRodBlock);
    manager.register(BarrierBlock);
    manager.register(MangroveRootsBlock);
    manager.register(LayeredSnowBlock);
    manager.register(CobwebBlock);
    manager.register(WitherRoseBlock);
    manager.register(FungusBlock);
    manager.register(NetherSproutsBlock);
    manager.register(SporeBlossomBlock);
    manager.register(ConduitBlock);
    manager.register(SpeleothemBlock);
    manager.register(TwistingVinesBlock);
    manager.register(WeepingVinesBlock);
    manager.register(CactusFlowerBlock);
    manager.register(SmallDripleafBlock);
    manager.register(BigDripleafStemBlock);
    manager.register(BigDripleafBlock);
    manager.register(CoralFanBlock);
    manager.register(CoralPlantBlock);
    manager.register(CoralBlock);
    manager.register(AmethystBlock);
    manager.register(AmethystClusterBlock);
    manager.register(BuddingAmethystBlock);
    manager.register(GrassBlock);
    manager.register(BonemealableFeaturePlacerBlock);
    manager.register(MyceliumBlock);
    manager.register(PodzolBlock);
    manager.register(RootedDirtBlock);
    manager.register(NyliumBlock);
    manager.register(BubbleColumnBlock);
    manager.register(NetherrackBlock);

    manager.register(FallingBlock);

    // Fire
    manager.register(SoulFireBlock);
    manager.register(FireBlock);
    manager.register(MagmaBlock);

    // Redstone
    manager.register(ButtonBlock);
    manager.register(BellBlock);
    manager.register(LeverBlock);
    manager.register(LightningRodBlock);
    manager.register(SculkSensorBlock);
    manager.register(MultifaceBlock);
    manager.register(SculkCatalystBlock);
    manager.register(SculkShriekerBlock);
    manager.register(ObserverBlock);
    manager.register(TripwireBlock);
    manager.register(TripwireHookBlock);

    // Piston
    manager.register(PistonBlock);
    manager.register(PistonExtensionBlock);
    manager.register(PistonHeadBlock);

    manager.register(RedstoneBlock);
    manager.register(RedstoneLamp);
    manager.register(RedstoneOreBlock);
    manager.register(CopperBulbBlock);
    manager.register(RedstoneTorchBlock);
    manager.register(RedstoneWireBlock);
    manager.register(RepeaterBlock);
    manager.register(ComparatorBlock);
    manager.register(CrafterBlock);
    manager.register(TargetBlock);
    manager.register(BarrelBlock);
    manager.register(HopperBlock);
    manager.register(ShulkerBoxBlock);
    manager.register(DropperBlock);
    manager.register(DispenserBlock);
    manager.register(LadderBlock);
    manager.register(DaylightDetectorBlock);

    // Rails
    manager.register(RailBlock);
    manager.register(DetectorRailBlock);
    manager.register(PoweredRailBlock);

    // Fluids
    manager.register_fluid(FlowingWater);
    manager.register_fluid(FlowingLava);
    Arc::new(manager)
}

// ActionResult.java
#[derive(PartialEq, Eq)]
pub enum BlockActionResult {
    /// Action was successful | Same as SUCCESS in vanilla
    Success,
    /// Action was successful and we should swing the hand for the server | Same as `SUCCESS_SERVER` in vanilla
    SuccessServer,
    /// Block other actions from being executed | Same as CONSUME in vanilla
    Consume,
    /// Allow other actions from being executed, but indicate it failed | Same as FAIL in vanilla
    Fail,
    /// Allow other actions from being executed | Same as PASS in vanilla
    Pass,
    /// Use default action for the block: `normal_use` | Same as `PASS_TO_DEFAULT_BLOCK_ACTION` in vanilla
    PassToDefaultBlockAction,
}

impl BlockActionResult {
    #[must_use]
    pub const fn consumes_action(&self) -> bool {
        matches!(self, Self::Consume | Self::Success | Self::SuccessServer)
    }
}

/// Marks a block with no registered behaviour. Never handed out as a real index.
const NO_BEHAVIOUR: u16 = u16::MAX;

pub struct BlockRegistry {
    block_indices: [u16; pumpkin_data::BlockId::COUNT as usize],
    behaviours: Vec<Arc<dyn BlockBehaviour>>,
    fluids: FxHashMap<u16, Arc<dyn FluidBehaviour>>,
}

impl Default for BlockRegistry {
    fn default() -> Self {
        Self {
            block_indices: [NO_BEHAVIOUR; pumpkin_data::BlockId::COUNT as usize],
            behaviours: Vec::new(),
            fluids: FxHashMap::default(),
        }
    }
}

#[derive(Debug)]
pub enum BlockPlacingError {
    InvalidGamemode,
    BlockOutOfWorld,
}

pub(crate) fn can_replace_with_other_block(block: &Block, state: &BlockState) -> bool {
    // Vanilla SnowLayerBlock.canBeReplaced: only a single layer gives way to another item.
    if block == &Block::SNOW {
        return SnowLikeProperties::from_state_id(state.id).layers == 1;
    }
    // Sculk veins allow replacement by another block despite their state flag.
    block == &Block::SCULK_VEIN || state.replaceable()
}

impl BlockRegistry {
    pub fn bone_meal(
        &self,
        block: &Block,
        world: &Arc<World>,
        position: &BlockPos,
        state_id: BlockStateId,
    ) -> bool {
        let Some(behaviour) = self.get_pumpkin_block(block.id) else {
            return false;
        };
        let args = BonemealArgs {
            world,
            block,
            position,
            state_id,
        };
        if !behaviour.is_valid_bonemeal_target(args) {
            return false;
        }
        if behaviour.is_bonemeal_success(args) {
            if let Some(server) = world.server.upgrade() {
                let mut event =
                    crate::plugin::api::events::block::block_fertilize::BlockFertilizeEvent::new(
                        *position,
                        world.clone(),
                        None,
                        vec![],
                    );
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    return false;
                }
            }
            behaviour.perform_bonemeal(args);
        }
        true
    }

    fn entity_blocks_block_placement(entity: &dyn EntityBase) -> bool {
        let base_entity = entity.get_entity();
        if base_entity.is_removed()
            || base_entity
                .no_physics
                .load(std::sync::atomic::Ordering::Relaxed)
            || entity.is_spectator()
        {
            return false;
        }

        if entity.get_living_entity().is_some() {
            return true;
        }

        let entity_type = base_entity.entity_type;
        let resource_name = entity_type.resource_name;
        entity_type == &pumpkin_data::entity::EntityType::END_CRYSTAL
            || entity_type == &pumpkin_data::entity::EntityType::FALLING_BLOCK
            || entity_type == &pumpkin_data::entity::EntityType::TNT
            || resource_name.ends_with("_minecart")
            || resource_name.ends_with("_boat")
            || resource_name.ends_with("_raft")
    }

    fn has_blocking_entity_in_box(world: &World, placed_box: &BoundingBox) -> bool {
        let players = world.players.load();
        if players.iter().any(|player| {
            Self::entity_blocks_block_placement(player.as_ref())
                && player
                    .get_entity()
                    .bounding_box
                    .load()
                    .intersects(placed_box)
        }) {
            return true;
        }

        world.entities.load().iter().any(|entity| {
            Self::entity_blocks_block_placement(entity.as_ref())
                && entity
                    .get_entity()
                    .bounding_box
                    .load()
                    .intersects(placed_box)
        })
    }

    /// Mirrors vanilla `BlockPlaceContext`: where the placed block would go, or `None` when `canPlace()` is false.
    pub fn placement_target(
        &self,
        world: &World,
        player: &Player,
        placed_block: &Block,
        use_item_on: &SUseItemOn,
        location: BlockPos,
        face: BlockDirection,
    ) -> Option<(BlockPos, BlockDirection, BlockIsReplacing)> {
        self.placement_target_with_state(world, player, placed_block, use_item_on, location, face)
            .map(|(pos, face, replacing, _)| (pos, face, replacing))
    }

    fn placement_target_with_state(
        &self,
        world: &World,
        player: &Player,
        placed_block: &Block,
        use_item_on: &SUseItemOn,
        location: BlockPos,
        face: BlockDirection,
    ) -> Option<(BlockPos, BlockDirection, BlockIsReplacing, BlockStateId)> {
        let clicked_block_pos = BlockPos(location.0);
        let (clicked_block, clicked_block_state) = world.get_block_and_state(&clicked_block_pos);

        let replace_clicked_block = if clicked_block == placed_block {
            self.can_update_at(
                world,
                clicked_block,
                clicked_block_state.id,
                &clicked_block_pos,
                face,
                use_item_on,
                player,
            )
            .then_some(BlockIsReplacing::Itself(clicked_block_state.id))
        } else if can_replace_with_other_block(clicked_block, clicked_block_state) {
            if clicked_block == &Block::WATER {
                use pumpkin_data::block_properties::WaterLikeProperties;
                let water_props = WaterLikeProperties::from_state_id(clicked_block_state.id);
                Some(BlockIsReplacing::Water(water_props.level))
            } else {
                Some(BlockIsReplacing::Other)
            }
        } else {
            None
        };

        if let Some(replacing) = replace_clicked_block {
            return Some((
                clicked_block_pos,
                face.opposite(),
                replacing,
                clicked_block_state.id,
            ));
        }

        let block_pos = BlockPos(location.0 + face.to_offset());
        let (previous_block, previous_block_state) = world.get_block_and_state(&block_pos);

        let replace_previous_block = if previous_block == placed_block {
            self.can_update_at(
                world,
                previous_block,
                previous_block_state.id,
                &block_pos,
                face.opposite(),
                use_item_on,
                player,
            )
            .then_some(BlockIsReplacing::Itself(previous_block_state.id))
        } else {
            can_replace_with_other_block(previous_block, previous_block_state).then(|| {
                if previous_block == &Block::WATER {
                    use pumpkin_data::block_properties::WaterLikeProperties;
                    let water_props = WaterLikeProperties::from_state_id(previous_block_state.id);
                    BlockIsReplacing::Water(water_props.level)
                } else {
                    BlockIsReplacing::None
                }
            })
        };

        replace_previous_block.map(|replacing| {
            (
                block_pos,
                face.opposite(),
                replacing,
                previous_block_state.id,
            )
        })
    }

    #[expect(clippy::too_many_lines, clippy::too_many_arguments)]
    pub fn place_block(
        &self,
        player: &Arc<Player>,
        placed_block: &'static Block,
        server: &Arc<Server>,
        use_item_on: &SUseItemOn,
        location: BlockPos,
        face: BlockDirection,
        held_stack: &ItemStack,
    ) -> Result<Option<(BlockPos, BlockStateId)>, BlockPlacingError> {
        let entity = &player.get_entity();
        let clicked_block_pos = BlockPos(location.0);
        let world = entity.world.load_full();
        let clicked_block = world.get_block(&clicked_block_pos);

        match player.gamemode.load() {
            pumpkin_util::GameMode::Spectator => {
                return Err(BlockPlacingError::InvalidGamemode);
            }
            pumpkin_util::GameMode::Adventure => {
                let can_place = held_stack
                    .get_data_component::<pumpkin_data::data_component_impl::CanPlaceOnImpl>()
                    .is_some_and(|comp| comp.matches_block(clicked_block));
                if !can_place {
                    return Err(BlockPlacingError::InvalidGamemode);
                }
            }
            _ => {}
        }

        if location.0.y + face.to_offset().y < world.get_bottom_y() {
            return Err(BlockPlacingError::BlockOutOfWorld);
        }

        if location.0.y + face.to_offset().y > world.get_top_y() {
            player.send_system_message_raw(
                &pumpkin_util::text::TextComponent::translate_cross(
                    pumpkin_data::translation::java::BUILD_TOOHIGH,
                    pumpkin_data::translation::bedrock::BUILD_TOOHIGH,
                    vec![pumpkin_util::text::TextComponent::text(
                        (world.get_top_y()).to_string(),
                    )],
                )
                .color_named(pumpkin_util::text::color::NamedColor::Red),
                true,
            );
            return Err(BlockPlacingError::BlockOutOfWorld);
        }

        let Some((final_block_pos, final_face, replacing, expected)) = self
            .placement_target_with_state(&world, player, placed_block, use_item_on, location, face)
        else {
            return Ok(None);
        };

        if world.is_in_spawn_protection(player, &final_block_pos) {
            player.send_system_message(&pumpkin_util::text::TextComponent::translate_cross(
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                [pumpkin_util::text::TextComponent::text(
                    player.gameprofile.name.clone(),
                )],
            ));
            return Ok(None);
        }

        if !self.can_place_at(
            Some(server),
            Some(&*world),
            &*world,
            Some(player),
            placed_block,
            placed_block.default_state,
            &final_block_pos,
            Some(final_face),
            Some(use_item_on),
        ) {
            return Ok(None);
        }

        let mut new_state = self.on_place(
            server,
            &world,
            player,
            placed_block,
            &final_block_pos,
            final_face,
            replacing,
            use_item_on,
        );

        if let Some(block_state_comp) =
            held_stack.get_data_component::<pumpkin_data::data_component_impl::BlockStateImpl>()
            && let Some(props) = placed_block.properties(new_state)
        {
            let mut prop_list = props.to_props();
            for (k, v) in block_state_comp.properties.iter() {
                for p in &mut prop_list {
                    if p.key().to_str() == k.as_ref() {
                        for state_entry in placed_block.states {
                            if let Some(sp) = placed_block.properties(state_entry.id)
                                && let Some(candidate) = sp
                                    .to_props()
                                    .into_iter()
                                    .find(|cp| cp.key() == p.key() && cp.value_str() == v.as_ref())
                            {
                                *p = candidate;
                                break;
                            }
                        }
                    }
                }
            }
            new_state = placed_block
                .from_properties(&prop_list)
                .to_state_id(placed_block);
        }

        // Mirror vanilla obstruction checks: only entities that block building should prevent
        // placement. (e.g. arrows/xp orbs/displays/markers should not)
        let state = BlockState::from_id(new_state);
        let mut buildable = true;
        for shape in state.get_block_collision_shapes_at(&final_block_pos) {
            let placed_box = shape.at_pos(final_block_pos);

            if Self::has_blocking_entity_in_box(world.as_ref(), &placed_box) {
                buildable = false;
                break;
            }
        }

        let mut can_build_event = crate::plugin::block::block_can_build::BlockCanBuildEvent {
            block_to_build: placed_block,
            buildable,
            player: player.clone(),
            block: clicked_block,
            cancelled: false,
        };
        can_build_event = server.plugin_manager.fire_blocking(server, can_build_event);
        if can_build_event.cancelled
            || !can_build_event.buildable
            || !Arc::ptr_eq(&player.world(), &world)
        {
            return Ok(None);
        }

        let mut event = crate::plugin::block::block_place::BlockPlaceEvent::new(
            player.clone(),
            placed_block,
            clicked_block,
            final_block_pos,
            true,
        );
        event = server.plugin_manager.fire_blocking(server, event);
        if event.cancelled || !Arc::ptr_eq(&player.world(), &world) {
            return Ok(None);
        }

        if !Self::place_block_with_item_data(
            &world,
            &final_block_pos,
            new_state,
            expected,
            (!held_stack.is_empty()).then_some(held_stack),
        ) {
            return Ok(None);
        }
        let (actual, current) = world.get_block_and_state_id(&final_block_pos);
        if actual == new_state.to_block() {
            self.player_placed(&world, actual, current, &final_block_pos, face, player);
            player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::PlacedBlock {
                    block_id: format!("minecraft:{}", actual.name),
                },
            );
        }
        world.emit_game_event_with_context(
            pumpkin_data::game_event::GameEvent::BlockPlace.name(),
            final_block_pos.to_centered_f64(),
            &crate::world::game_event::GameEventContext::new(
                Some(player.as_ref()),
                Some(world.get_block_state(&final_block_pos)),
            ),
        );
        Ok(Some((
            final_block_pos,
            world.get_block_state_id(&final_block_pos),
        )))
    }

    fn place_block_with_item_data(
        world: &Arc<World>,
        position: &BlockPos,
        state: BlockStateId,
        expected: BlockStateId,
        stack: Option<&ItemStack>,
    ) -> bool {
        let Some(placement) =
            world.place_block_state_if(position, state, BlockFlags::NOTIFY_ALL, |current| {
                current == expected && current != state
            })
        else {
            return false;
        };
        world.play_bedrock_level_sound(
            "place",
            &position.to_centered_f64(),
            BlockState::to_be_network_id(state) as i32,
        );
        if let (Some(mut entity), Some(stack)) = (placement.entity, stack)
            && world.is_registered_block_entity(&entity)
        {
            if let Some(data) =
                stack.get_data_component::<pumpkin_data::data_component_impl::BlockEntityDataImpl>()
                && let Some(expected) = block_entity_path(entity.resource_location())
            {
                let id_matches = data
                    .nbt
                    .get_string("id")
                    .is_none_or(|id| block_entity_path(id) == Some(expected));
                if id_matches {
                    let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
                    entity.write_internal(&mut nbt);
                    for (key, value) in &data.nbt.child_tags {
                        if !matches!(key.as_ref(), "x" | "y" | "z" | "id") {
                            nbt.child_tags.insert(key.clone(), value.clone());
                        }
                    }
                    if let Some(reloaded) = crate::block::entities::block_entity_from_nbt(&nbt) {
                        if !world.replace_block_entity(&entity, reloaded.clone()) {
                            return true;
                        }
                        entity = reloaded;
                    }
                }
            }
            if world.is_registered_block_entity(&entity) {
                entity.apply_item_components(stack);
            }
        }
        true
    }

    #[allow(clippy::expect_used)]
    pub fn register<T: BlockBehaviour + BlockMetadata + 'static>(&mut self, block: T) {
        let ids = T::ids();
        let idx = u16::try_from(self.behaviours.len())
            .ok()
            .filter(|idx| *idx != NO_BEHAVIOUR)
            .expect("Too many block behaviours for the index table");
        self.behaviours.push(Arc::new(block));
        for i in ids {
            self.block_indices[i.as_u16() as usize] = idx;
        }
    }

    pub fn register_fluid<T: FluidBehaviour + FluidMetadata + 'static>(&mut self, fluid: T) {
        let ids = T::ids();
        let val = Arc::new(fluid);
        self.fluids.reserve(ids.len());
        for i in ids {
            self.fluids.insert(i, val.clone());
        }
    }

    pub fn on_synced_block_event(
        &self,
        block: &Block,
        world: &Arc<World>,
        position: &BlockPos,
        r#type: u8,
        data: u8,
    ) -> bool {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.on_synced_block_event(OnSyncedBlockEventArgs {
                world,
                block,
                position,
                r#type,
                data,
            });
        }
        false
    }

    pub fn on_entity_collision(
        &self,
        block: &Block,
        world: &Arc<World>,
        entity: &dyn EntityBase,
        position: &BlockPos,
        state: &BlockState,
        server: &Server,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.on_entity_collision(OnEntityCollisionArgs {
                server,
                world,
                block,
                state,
                position,
                entity,
            });
        }
    }

    pub fn on_entity_step(
        &self,
        block: &Block,
        world: &Arc<World>,
        entity: &dyn EntityBase,
        position: &BlockPos,
        state: &BlockState,
    ) {
        if let Some(pumpkin_block) = self.get_pumpkin_block(block.id) {
            pumpkin_block.on_entity_step(OnEntityStepArgs {
                world,
                block,
                state,
                position,
                entity,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_projectile_hit(
        &self,
        block: &Block,
        world: &Arc<World>,
        projectile: &dyn EntityBase,
        position: &BlockPos,
        state: &BlockState,
        hit_pos: &Vector3<f64>,
        server: &Server,
    ) {
        if let Some(pumpkin_block) = self.get_pumpkin_block(block.id) {
            pumpkin_block.on_projectile_hit(OnProjectileHitArgs {
                server,
                world,
                block,
                state,
                position,
                projectile,
                hit_pos,
            });
        }
    }

    pub fn on_entity_collision_fluid(&self, fluid: &'static Fluid, entity: &dyn EntityBase) {
        let pumpkin_fluid = self.get_pumpkin_fluid(fluid.id);
        if let Some(pumpkin_fluid) = pumpkin_fluid {
            pumpkin_fluid.on_entity_collision(entity);
        }
    }

    pub fn on_use(
        &self,
        block: &Block,
        player: &Arc<Player>,
        position: &BlockPos,
        hit: &BlockHitResult<'_>,
        server: &Server,
        world: &Arc<World>,
    ) -> BlockActionResult {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.normal_use(NormalUseArgs {
                server,
                world,
                block,
                position,
                player,
                hit,
            });
        }
        BlockActionResult::Pass
    }

    pub fn get_screen_handler_factory(
        &self,
        block: &Block,
        player: &Arc<Player>,
        position: &BlockPos,
        server: &Server,
        world: &Arc<World>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.get_screen_handler_factory(GetScreenHandlerFactoryArgs {
                server,
                world,
                block,
                position,
                player,
            });
        }
        None
    }

    pub fn explode(
        &self,
        block: &Block,
        world: &Arc<World>,
        position: &BlockPos,
        explosion: &crate::world::Explosion<'_>,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.explode(ExplodeArgs {
                world,
                block,
                position,
                explosion,
            });
        }
    }

    #[expect(clippy::too_many_arguments)]
    pub fn use_with_item(
        &self,
        block: &Block,
        player: &Arc<Player>,
        position: &BlockPos,
        hit: &BlockHitResult<'_>,
        item_stack: &mut ItemStack,
        equipment_slot: &EquipmentSlot,
        server: &Server,
        world: &Arc<World>,
    ) -> BlockActionResult {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.use_with_item(UseWithItemArgs {
                server,
                world,
                block,
                position,
                player,
                hit,
                item_stack,
                equipment_slot,
            });
        }
        BlockActionResult::Pass
    }

    pub fn use_with_item_fluid(
        &self,
        fluid: &'static Fluid,
        player: &Arc<Player>,
        position: BlockPos,
        item: &Item,
        server: &Server,
        world: &Arc<World>,
    ) -> BlockActionResult {
        let pumpkin_fluid = self.get_pumpkin_fluid(fluid.id);
        if let Some(pumpkin_fluid) = pumpkin_fluid {
            return pumpkin_fluid.use_with_item(fluid, player, position, item, server, world);
        }
        BlockActionResult::Pass
    }

    #[expect(clippy::too_many_arguments)]
    pub fn can_place_at(
        &self,
        server: Option<&Server>,
        world: Option<&World>,
        block_accessor: &dyn BlockAccessor,
        player: Option<&Player>,
        block: &Block,
        state: &BlockState,
        position: &BlockPos,
        direction: Option<BlockDirection>,
        use_item_on: Option<&SUseItemOn>,
    ) -> bool {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.can_place_at(CanPlaceAtArgs {
                server,
                world,
                block_accessor,
                block,
                state,
                position,
                direction,
                player,
                use_item_on,
            });
        }
        true
    }

    #[expect(clippy::too_many_arguments)]
    pub fn can_update_at(
        &self,
        world: &World,
        block: &Block,
        state_id: BlockStateId,
        position: &BlockPos,
        direction: BlockDirection,
        use_item_on: &SUseItemOn,
        player: &Player,
    ) -> bool {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.can_update_at(CanUpdateAtArgs {
                world,
                block,
                state_id,
                position,
                direction,
                player,
                use_item_on,
            });
        }
        false
    }

    #[expect(clippy::too_many_arguments)]
    pub fn on_place(
        &self,
        server: &Server,
        world: &World,
        player: &Player,
        block: &Block,
        position: &BlockPos,
        direction: BlockDirection,
        replacing: BlockIsReplacing,
        use_item_on: &SUseItemOn,
    ) -> BlockStateId {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.on_place(OnPlaceArgs {
                server,
                world,
                block,
                position,
                direction,
                player,
                replacing,
                use_item_on,
            });
        }
        block.default_state.id
    }

    pub fn player_placed(
        &self,
        world: &Arc<World>,
        block: &Block,
        state_id: BlockStateId,
        position: &BlockPos,
        direction: BlockDirection,
        player: &Player,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.player_placed(PlayerPlacedArgs {
                world,
                block,
                state_id,
                position,
                direction,
                player,
            });
        }
    }

    pub(crate) fn on_placed(
        &self,
        world: &Arc<World>,
        block: &Block,
        placed_entity: Option<&Arc<dyn BlockEntity>>,
        position: &BlockPos,
        old_state_id: BlockStateId,
        notify: bool,
    ) -> Option<BlockStateId> {
        let state_id = world
            .get_block_state_id_if_loaded(position)
            .filter(|&state| Block::from_state_id(state) == block)?;
        let block_entity = placed_entity.filter(|entity| world.is_registered_block_entity(entity));

        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.placed(PlacedArgs {
                world,
                block,
                state_id,
                old_state_id,
                position,
                notify,
                block_entity,
            });
        }
        if let Some(entity) = block_entity {
            // A placement callback can reenter world code and install another entity.
            world.broadcast_block_entity(entity);
        }
        Some(state_id)
    }

    pub fn on_placed_fluid(
        &self,
        world: &Arc<World>,
        fluid: &'static Fluid,
        state_id: BlockStateId,
        position: &BlockPos,
        old_state_id: BlockStateId,
        notify: bool,
    ) {
        let pumpkin_fluid = self.get_pumpkin_fluid(fluid.id);
        if let Some(pumpkin_fluid) = pumpkin_fluid {
            pumpkin_fluid.placed(world, fluid, state_id, position, old_state_id, notify);
        }
    }

    pub fn on_landed_upon(
        &self,
        block: &Block,
        world: &Arc<World>,
        fall_distance: f64,
        entity: &dyn EntityBase,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.on_landed_upon(OnLandedUponArgs {
                world,
                block,
                fall_distance,
                entity,
            });
        } else {
            let reduced_fall_distance =
                fall_distance * f64::from(1.0 - block.fall_distance_reduction);
            entity.cause_fall_damage(entity, reduced_fall_distance, 1.0);
        }
    }

    pub fn bounce_on(
        &self,
        world: &Arc<World>,
        block: &Block,
        state: &BlockState,
        position: &BlockPos,
        entity: &dyn EntityBase,
        fall_distance: f64,
    ) {
        if let Some(pumpkin_block) = self.get_pumpkin_block(block.id) {
            pumpkin_block.bounce_on(BounceOnArgs {
                world,
                block,
                state,
                position,
                entity,
                fall_distance,
            });
        }
    }

    pub fn attack(
        &self,
        world: &Arc<World>,
        block: &Block,
        state: &BlockState,
        position: &BlockPos,
        player: &Arc<Player>,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.attack(AttackArgs {
                world,
                block,
                state,
                position,
                player,
            });
        }
    }

    pub fn broken(
        &self,
        world: &Arc<World>,
        block: &Block,
        player: &Arc<Player>,
        position: &BlockPos,
        server: &Server,
        state: &BlockState,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.broken(BrokenArgs {
                block,
                player,
                position,
                server,
                world,
                state,
            });
        }
    }

    pub fn on_state_replaced(
        &self,
        world: &Arc<World>,
        block: &Block,
        position: &BlockPos,
        old_state_id: BlockStateId,
        moved: bool,
        flags: BlockFlags,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.on_state_replaced(OnStateReplacedArgs {
                world,
                block,
                old_state_id,
                position,
                moved,
                flags,
            });
        }
    }

    /// Updates state of all neighbors of the block
    pub fn post_process_state(
        &self,
        world: &Arc<World>,
        position: &BlockPos,
        block: &Block,
        flags: BlockFlags,
    ) {
        let state_id = world.get_block_state_id(position);
        for direction in BlockDirection::all() {
            let neighbor_pos = position.offset(direction.to_offset());
            let neighbor_state_id = world.get_block_state_id(&neighbor_pos);
            let pumpkin_block = self.get_pumpkin_block(block.id);
            if let Some(pumpkin_block) = pumpkin_block {
                let new_state =
                    pumpkin_block.get_state_for_neighbor_update(GetStateForNeighborUpdateArgs {
                        world,
                        block,
                        state_id,
                        position,
                        direction: direction.opposite(),
                        neighbor_position: &neighbor_pos,
                        neighbor_state_id,
                    });
                world.set_block_state(&neighbor_pos, new_state, flags);
            }
        }
    }

    pub fn prepare(
        &self,
        world: &Arc<World>,
        position: &BlockPos,
        block: &Block,
        state_id: BlockStateId,
        flags: BlockFlags,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.prepare(PrepareArgs {
                world,
                block,
                state_id,
                position,
                flags,
            });
        }
    }

    #[expect(clippy::too_many_arguments)]
    pub fn get_state_for_neighbor_update(
        &self,
        world: &World,
        block: &Block,
        state_id: BlockStateId,
        position: &BlockPos,
        direction: BlockDirection,
        neighbor_location: &BlockPos,
        neighbor_state_id: BlockStateId,
    ) -> BlockStateId {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.get_state_for_neighbor_update(GetStateForNeighborUpdateArgs {
                world,
                block,
                state_id,
                position,
                direction,
                neighbor_position: neighbor_location,
                neighbor_state_id,
            });
        }
        state_id
    }

    pub fn update_neighbors(&self, world: &Arc<World>, position: &BlockPos, flags: BlockFlags) {
        for direction in BlockDirection::abstract_block_update_order() {
            let pos = position.offset(direction.to_offset());

            world.replace_with_state_for_neighbor_update(&pos, direction.opposite(), flags);
        }
    }

    pub fn on_neighbor_update(
        &self,
        world: &Arc<World>,
        block: &Block,
        position: &BlockPos,
        source_block: &Block,
        notify: bool,
    ) {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            pumpkin_block.on_neighbor_update(OnNeighborUpdateArgs {
                world,
                block,
                position,
                source_block,
                notify,
            });
        }
    }

    /// Vanilla `PistonStructureResolver.isSticky`.
    #[must_use]
    pub fn is_sticky(&self, block: &Block) -> bool {
        self.get_pumpkin_block(block.id)
            .is_some_and(|behaviour| behaviour.is_sticky())
    }

    /// Vanilla `PistonStructureResolver.canStickToEachOther`.
    #[must_use]
    pub fn can_stick_to_each_other(&self, block: &Block, other: &Block) -> bool {
        let can_stick_to = |from: &Block, to: &Block| {
            self.get_pumpkin_block(from.id)
                .is_none_or(|behaviour| behaviour.can_stick_to(to))
        };
        can_stick_to(block, other)
            && can_stick_to(other, block)
            && (self.is_sticky(block) || self.is_sticky(other))
    }

    #[must_use]
    pub fn launches_entities_when_moved(&self, block: &Block) -> bool {
        self.get_pumpkin_block(block.id)
            .is_some_and(|behaviour| behaviour.launches_entities_when_moved())
    }

    #[must_use]
    pub fn is_sticky_for_entities(&self, block: &Block) -> bool {
        self.get_pumpkin_block(block.id)
            .is_some_and(|behaviour| behaviour.is_sticky_for_entities())
    }

    #[inline]
    #[must_use]
    pub fn get_pumpkin_block(&self, block: BlockId) -> Option<&Arc<dyn BlockBehaviour>> {
        let idx = self.block_indices[block.as_u16() as usize];
        if idx == NO_BEHAVIOUR {
            None
        } else {
            self.behaviours.get(idx as usize)
        }
    }

    #[must_use]
    pub fn get_pumpkin_fluid(&self, fluid_id: u16) -> Option<&Arc<dyn FluidBehaviour>> {
        self.fluids.get(&fluid_id)
    }

    #[must_use]
    pub fn emits_redstone_power(
        &self,
        block: &Block,
        state: &BlockState,
        direction: BlockDirection,
    ) -> bool {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.emits_redstone_power(EmitsRedstonePowerArgs {
                block,
                state,
                direction,
            });
        }
        false
    }

    #[must_use]
    pub fn is_signal_source(&self, block: &Block, state: &BlockState) -> bool {
        self.get_pumpkin_block(block.id)
            .is_some_and(|pumpkin_block| {
                BlockDirection::all().into_iter().any(|direction| {
                    pumpkin_block.emits_redstone_power(EmitsRedstonePowerArgs {
                        block,
                        state,
                        direction,
                    })
                })
            })
    }

    pub fn get_weak_redstone_power(
        &self,
        block: &Block,
        world: &World,
        position: &BlockPos,
        state: &BlockState,
        direction: BlockDirection,
    ) -> u8 {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.get_weak_redstone_power(GetRedstonePowerArgs {
                world,
                block,
                state,
                position,
                direction,
            });
        }
        0
    }

    pub fn get_strong_redstone_power(
        &self,
        block: &Block,
        world: &World,
        position: &BlockPos,
        state: &BlockState,
        direction: BlockDirection,
    ) -> u8 {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.get_strong_redstone_power(GetRedstonePowerArgs {
                world,
                block,
                state,
                position,
                direction,
            });
        }
        0
    }

    pub fn get_inside_collision_shape(
        &self,
        block: &Block,
        world: &World,
        state: &BlockState,
        position: &BlockPos,
    ) -> BoundingBox {
        let pumpkin_block = self.get_pumpkin_block(block.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.get_inside_collision_shape(GetInsideCollisionShapeArgs {
                world,
                block,
                state,
                position,
            });
        }
        BoundingBox::full_block()
    }

    #[must_use]
    pub fn mirror(
        &self,
        block: &Block,
        state_id: BlockStateId,
        mirror: Mirror,
    ) -> &'static BlockState {
        self.get_pumpkin_block(block.id).map_or_else(
            || block.mirror(state_id, mirror),
            |pumpkin_block| pumpkin_block.mirror(block, state_id, mirror),
        )
    }

    #[must_use]
    pub fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        self.get_pumpkin_block(block.id).map_or_else(
            || block.rotate(state_id, rotation),
            |pumpkin_block| pumpkin_block.rotate(block, state_id, rotation),
        )
    }

    #[must_use]
    pub fn is_pathfindable(
        &self,
        block: &Block,
        state: &BlockState,
        computation_type: PathComputationType,
    ) -> bool {
        if block == &Block::WATER || block == &Block::LAVA {
            return pumpkin_data::fluid::Fluid::of_block_state(state.id).is_pathfindable();
        }
        self.get_pumpkin_block(block.id).map_or_else(
            || match computation_type {
                PathComputationType::Water => pumpkin_data::fluid::Fluid::of_block_state(state.id)
                    .has_tag(&tag::Fluid::MINECRAFT_WATER),
                PathComputationType::Land | PathComputationType::Air => !state.is_full_cube(),
            },
            |pumpkin_block| pumpkin_block.is_pathfindable(state, computation_type),
        )
    }
}

#[cfg(test)]
mod replacement_tests {
    use super::can_replace_with_other_block;
    use pumpkin_data::{
        Block, BlockState,
        block_properties::{GlowLichenLikeProperties, SnowLikeProperties},
    };

    fn barrel_item() -> pumpkin_data::item_stack::ItemStack {
        use pumpkin_data::{
            data_component_impl::{BlockEntityDataImpl, CustomNameImpl},
            item::Item,
            item_stack::ItemStack,
        };
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_util::text::TextComponent;
        let mut stack = ItemStack::new(1, &Item::BARREL);
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", ":barrel".to_string());
        pumpkin_inventory::sync_write_items_to_nbt(&[ItemStack::new(3, &Item::IRON_ORE)], &mut nbt);
        stack.set_data_component(BlockEntityDataImpl { nbt });
        stack.set_data_component(CustomNameImpl {
            name: TextComponent::text("Tools"),
        });

        stack
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn placed_barrel_keeps_item_data_and_wall_sign_opens_its_editor()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::item::Item;
        use pumpkin_util::{
            GameMode, Hand, PermissionLvl, math::position::BlockPos, text::TextComponent,
        };
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let clicked = pos.south();
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &clicked,
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let player = server
            .spawn_simulated_player(
                &world,
                "BarrelPlacer",
                pos.north().north().to_f64(),
                GameMode::Survival,
            )
            .await?;
        player.set_permission_level(PermissionLvl::Four)?;
        assert_eq!(world.get_block(&pos), &Block::AIR);
        assert!(world.get_existing_block_entity(&pos).is_none());
        let hand = player.player().inventory();
        hand.set_stack_in_hand(Hand::Right, barrel_item());
        player.use_block(&clicked, Hand::Right)?;
        assert_eq!(world.get_block(&pos), &Block::BARREL);
        assert!(hand.get_stack_in_hand(Hand::Right).is_empty());
        let configured = world
            .get_existing_block_entity(&pos)
            .ok_or("missing configured barrel")?;
        assert_eq!(
            configured.get_custom_name().map(TextComponent::get_text),
            Some("Tools".to_string())
        );
        let inventory = configured
            .get_inventory()
            .ok_or("missing barrel inventory")?;
        let iron = inventory.get_stack(0);
        assert_eq!((iron.get_item(), iron.item_count), (&Item::IRON_ORE, 3));
        let support = clicked.east();
        world.set_block_state(
            &support,
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        hand.set_stack_in_hand(
            Hand::Right,
            pumpkin_data::item_stack::ItemStack::new(1, &Item::OAK_SIGN),
        );
        player.use_block(&support, Hand::Right)?;
        let sign_pos = support.north();
        assert_eq!(world.get_block(&sign_pos), &Block::OAK_WALL_SIGN);
        let owner = world
            .get_live_block_entity(&sign_pos)
            .ok_or("missing wall sign")?;
        let sign = crate::block::entities::sign::SignEntityRef::from_block_entity(owner.as_ref())
            .ok_or("wrong sign owner")?;
        assert_eq!(
            *sign
                .currently_editing_player()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Some(player.player().gameprofile.id)
        );
        player.disconnect().await?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn placed_item_and_command_ignore_a_barrel_installed_by_a_reentrant_callback()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::BlockRegistry;
        use crate::block::entities::{BlockEntity, barrel::BarrelBlockEntity};
        use crate::world::World;
        use pumpkin_data::item::Item;
        use pumpkin_data::item_stack::ItemStack;
        use pumpkin_inventory::Inventory;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
        use std::sync::Arc;

        struct ReentrantRemoval(BlockPos);

        impl BlockEntity for ReentrantRemoval {
            fn resource_location(&self) -> &'static str {
                "minecraft:furnace"
            }

            fn get_position(&self) -> BlockPos {
                self.0
            }

            fn from_nbt(_nbt: &NbtCompound, position: BlockPos) -> Self {
                Self(position)
            }

            fn write_nbt(&self, _nbt: &mut NbtCompound) {}

            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, pos: &BlockPos) {
                world.set_block_state(pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
                world.set_block_state(pos, Block::BARREL.default_state.id, BlockFlags::NOTIFY_ALL);
                let replacement = Arc::new(BarrelBlockEntity::new(*pos));
                replacement.set_stack(0, ItemStack::new(7, &Item::DIAMOND));
                world.add_block_entity(replacement);
            }
        }

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = pos.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let stack = barrel_item();
        assert!(!BlockRegistry::place_block_with_item_data(
            &world,
            &BlockPos::new(8, i32::MAX, 8),
            Block::BARREL.default_state.id,
            Block::AIR.default_state.id,
            Some(&stack)
        ));
        for command in [false, true] {
            world.set_block_state(
                &pos,
                Block::FURNACE.default_state.id,
                BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
            );
            world.add_block_entity(Arc::new(ReentrantRemoval(pos)));
            if command {
                let input = crate::command::argument_types::block::BlockInput::new(
                    &Block::BARREL,
                    Block::BARREL.default_state.id,
                    Vec::new(),
                    Some(NbtCompound::new()),
                );
                assert!(world.place_block_input(&pos, &input, BlockFlags::NOTIFY_ALL));
            } else {
                assert!(BlockRegistry::place_block_with_item_data(
                    &world,
                    &pos,
                    Block::BARREL.default_state.id,
                    Block::FURNACE.default_state.id,
                    Some(&stack),
                ));
            }
            let replacement = world
                .get_block_entity(&pos)
                .ok_or("missing replacement barrel")?;
            assert!(replacement.get_custom_name().is_none());
            let inventory = replacement
                .get_inventory()
                .ok_or("missing replacement inventory")?;
            let contents = inventory.get_stack(0);
            assert_eq!(
                (contents.get_item(), contents.item_count),
                (&Item::DIAMOND, 7)
            );
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn sculk_vein_can_be_replaced_when_dry_or_waterlogged() {
        let block = &Block::SCULK_VEIN;
        for waterlogged in [false, true] {
            let mut properties = GlowLichenLikeProperties::default(block);
            properties.down = true;
            properties.waterlogged = waterlogged;
            let state = BlockState::from_id(properties.to_state_id(block));
            assert!(!state.replaceable());
            assert!(can_replace_with_other_block(block, state));
        }
    }

    #[test]
    fn only_single_layer_snow_can_be_replaced() {
        let block = &Block::SNOW;
        for (layers, expected) in [(1, true), (2, false), (8, false)] {
            let mut properties = SnowLikeProperties::default(block);
            properties.layers = layers;
            let state = BlockState::from_id(properties.to_state_id(block));
            assert!(state.replaceable());
            assert_eq!(can_replace_with_other_block(block, state), expected);
        }
    }

    #[test]
    fn other_blocks_keep_their_replacement_flags() {
        for (block, expected) in [
            (&Block::AIR, true),
            (&Block::WATER, true),
            (&Block::SHORT_GRASS, true),
            (&Block::GLOW_LICHEN, true),
            (&Block::RESIN_CLUMP, true),
            (&Block::STONE, false),
            (&Block::OAK_SLAB, false),
        ] {
            assert_eq!(
                can_replace_with_other_block(block, block.default_state),
                expected
            );
        }
    }
}
