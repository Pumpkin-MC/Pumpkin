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
use crate::block::fluid::lava::FlowingLava;
use crate::block::fluid::water::FlowingWater;
use crate::block::{
    BlockBehaviour, BlockHitResult, BlockMetadata, BlockPlaceContext, BonemealArgs, BounceOnArgs,
    FluidMetadata, GetInsideCollisionShapeArgs, GetScreenHandlerFactoryArgs, OnEntityCollisionArgs,
    OnEntityStepArgs, OnLandedUponArgs, OnProjectileHitArgs, PathComputationType,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::server::Server;
use crate::world::World;
use pumpkin_data::BlockStateId;
use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockState};
use pumpkin_inventory::screen_handler::ScreenHandlerFactory;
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
pub use super::placement::BlockPlacingError;
use super::{
    AttackArgs, BrokenArgs, CanPlaceAtArgs, CanUpdateAtArgs, EmitsRedstonePowerArgs, ExplodeArgs,
    GetRedstonePowerArgs, GetStateForNeighborUpdateArgs, NormalUseArgs, OnPlaceArgs,
    OnStateReplacedArgs, OnSyncedBlockEventArgs, PlacedArgs, PlayerPlacedArgs, PrepareArgs,
    UseWithItemArgs,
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
    CopperGolemStatueBlock, WeatheringCopperBlock, WeatheringCopperGrateBlock,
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
    manager.register_override(MangrovePropaguleBlock);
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
    manager.register_override(TrappedChestBlock);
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
    manager.register_override(EyeblossomBlock);
    manager.register(PotatoBlock);
    manager.register(BeetrootBlock);
    manager.register(TorchFlowerBlock);
    manager.register(PitcherCropBlock);
    manager.register(CaveVinesBlock);
    manager.register_override(AzaleaBlock);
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
    manager.register(WeatheringCopperGrateBlock);
    manager.register(CommandBlock);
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
    manager.register_override(WitherRoseBlock);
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
    /// Type name of each entry in `behaviours`, so tests can check which family a block resolves to.
    #[cfg(test)]
    behaviour_names: Vec<&'static str>,
    /// `register_override` calls that did not replace any earlier registration.
    #[cfg(test)]
    overrides_without_target: Vec<&'static str>,
}

impl Default for BlockRegistry {
    fn default() -> Self {
        Self {
            block_indices: [NO_BEHAVIOUR; pumpkin_data::BlockId::COUNT as usize],
            behaviours: Vec::new(),
            fluids: FxHashMap::default(),
            #[cfg(test)]
            behaviour_names: Vec::new(),
            #[cfg(test)]
            overrides_without_target: Vec::new(),
        }
    }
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

    #[allow(clippy::expect_used)]
    pub fn register<T: BlockBehaviour + BlockMetadata + 'static>(&mut self, block: T) {
        self.register_inner(block, false);
    }

    /// Registers a block behaviour that intentionally replaces a broader tag-based registration
    /// (for example a specific flower or sapling registered after its tag family).
    #[allow(clippy::expect_used)]
    pub fn register_override<T: BlockBehaviour + BlockMetadata + 'static>(&mut self, block: T) {
        self.register_inner(block, true);
    }

    #[allow(clippy::expect_used)]
    fn register_inner<T: BlockBehaviour + BlockMetadata + 'static>(
        &mut self,
        block: T,
        allow_override: bool,
    ) {
        let ids = T::ids();
        let idx = u16::try_from(self.behaviours.len())
            .ok()
            .filter(|idx| *idx != NO_BEHAVIOUR)
            .expect("Too many block behaviours for the index table");
        self.behaviours.push(Arc::new(block));
        #[cfg(test)]
        {
            self.behaviour_names.push(std::any::type_name::<T>());
            if allow_override
                && ids
                    .iter()
                    .all(|i| self.block_indices[i.as_u16() as usize] == NO_BEHAVIOUR)
            {
                self.overrides_without_target
                    .push(std::any::type_name::<T>());
            }
        }
        for i in ids {
            let slot = &mut self.block_indices[i.as_u16() as usize];
            debug_assert!(
                allow_override || *slot == NO_BEHAVIOUR,
                "Duplicate block behaviour registration for block `{}` (type `{}`); use `register_override` if intentional",
                i.to_block().name,
                std::any::type_name::<T>(),
            );
            *slot = idx;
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
        place_context: Option<&BlockPlaceContext>,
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
                place_context,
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
        place_context: &BlockPlaceContext,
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
                place_context,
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
        place_context: &BlockPlaceContext,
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
                place_context,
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
            pumpkin_block.on_state_placed(PlacedArgs {
                world,
                block,
                state_id,
                old_state_id,
                position,
                notify,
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
        world: &Arc<World>,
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
mod tests {
    use pumpkin_data::tag::{self, Taggable};
    use pumpkin_data::{Block, BlockId};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn decorated_pot_placement_respects_comparator_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        check_pot_notification(true).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn decorated_pot_reload_respects_comparator_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        check_pot_notification(false).await
    }

    use crate::plugin::{
        BoxFuture, EventRwHandler, api::events::block::block_physics::BlockPhysicsEvent,
    };
    use crate::server::Server;
    use pumpkin_util::math::position::BlockPos;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct CancelFirstPotUpdate(BlockPos, AtomicUsize);

    impl EventRwHandler<BlockPhysicsEvent> for CancelFirstPotUpdate {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                // Ignore placement physics before the pot receives its item.
                if event.block_pos == self.0.east()
                    && event
                        .world
                        .get_live_block_entity(&self.0)
                        .and_then(crate::block::entities::BlockEntity::get_inventory)
                        .is_some_and(|inventory| inventory.get_stack(0).item_count == 32)
                {
                    event.cancelled = self.1.fetch_add(1, Ordering::Relaxed) == 0;
                }
            })
        }
    }

    async fn check_pot_notification(place: bool) -> Result<(), Box<dyn std::error::Error>> {
        use super::BlockRegistry;
        use crate::plugin::EventPriority;
        use pumpkin_data::{
            block_properties::{ComparatorLikeProperties, HorizontalFacing},
            data_component_impl::{BlockEntityDataImpl, ContainerImpl},
            dimension::Dimension,
            item::Item,
            item_stack::ItemStack,
        };
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk.clone());
        let entities = world.level.get_entity_chunk(pos.chunk_position()).await;
        world.activate_entity_chunk(&entities);
        let reader = pos.east();
        let flags = BlockFlags::NOTIFY_ALL;
        world.set_block_state(&reader.down(), Block::STONE.default_state.id, flags);
        let mut props = ComparatorLikeProperties::default(&Block::COMPARATOR);
        props.facing = HorizontalFacing::West;
        world.set_block_state(&reader, props.to_state_id(&Block::COMPARATOR), flags);
        let state = Block::DECORATED_POT.default_state.id;
        if !place {
            world.set_block_state(&pos, state, flags);
        }
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        let handler = Arc::new(CancelFirstPotUpdate(pos, AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", "minecraft:decorated_pot".to_owned());
        let contents = ItemStack::new(32, &Item::DIAMOND);
        if place {
            let mut item = ItemStack::new(1, &Item::DECORATED_POT);
            item.set_data_component(BlockEntityDataImpl { nbt });
            item.set_data_component(ContainerImpl {
                items: vec![(0, contents)],
            });
            assert!(BlockRegistry::place_block_with_item_data(
                &world,
                &pos,
                state,
                Block::AIR.default_state.id,
                Some(&item),
                false
            ));
        } else {
            nbt.put_compound("item", contents.to_nbt().unwrap());
            assert_eq!(world.load_block_entity_nbt(pos, &nbt), Some(true));
        }
        assert_eq!(handler.1.load(Ordering::Relaxed), 1);
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        assert!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .get(&pos)
                .and_then(|tag| tag.get_compound("item"))
                .is_some()
        );
        server.shutdown().await;
        Ok(())
    }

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
        player.use_block_face(&clicked, pumpkin_data::BlockDirection::North, Hand::Right)?;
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
        player.use_block_face(&support, pumpkin_data::BlockDirection::North, Hand::Right)?;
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
    async fn command_block_item_applies_feedback_rule() -> Result<(), Box<dyn std::error::Error>> {
        use super::BlockRegistry;
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.send_command_feedback = false;
            info
        });
        let state = Block::COMMAND_BLOCK.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let track_output = |pos| {
            world
                .get_block_entity_nbt(pos)
                .and_then(|nbt| nbt.get_bool("TrackOutput"))
        };
        assert_eq!(track_output(&pos), Some(true));
        assert!(BlockRegistry::place_block_with_item_data(
            &world,
            &pos.east(),
            state,
            Block::AIR.default_state.id,
            Some(&ItemStack::new(1, &Item::COMMAND_BLOCK)),
            true,
        ));
        assert_eq!(track_output(&pos.east()), Some(false));
        world.level.shutdown().await;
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
            Some(&stack),
            false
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
                    false,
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
    fn all_blocks() -> impl Iterator<Item = &'static Block> {
        (0..BlockId::COUNT)
            .filter_map(BlockId::new)
            .map(BlockId::to_block)
    }

    /// Short type name (`DoorBlock`) of the behaviour `block` resolves to.
    fn behaviour_of(registry: &super::BlockRegistry, block: &Block) -> Option<&'static str> {
        let idx = registry.block_indices[block.id.as_u16() as usize];
        (idx != super::NO_BEHAVIOUR).then(|| {
            let name = registry.behaviour_names[idx as usize];
            name.rsplit("::").next().unwrap_or(name)
        })
    }

    #[test]
    fn default_registry_has_no_unintended_duplicate_registrations() {
        let _registry = super::default_registry();
    }

    #[test]
    fn every_override_replaces_an_earlier_registration() {
        let registry = super::default_registry();
        assert!(
            registry.overrides_without_target.is_empty(),
            "register_override without a broader registration to replace: {:?}",
            registry.overrides_without_target
        );
    }

    /// Vanilla uses one class per family (copper variants extend it), so every member
    /// must resolve to the family behaviour.
    #[test]
    fn block_families_resolve_to_their_vanilla_behaviour() {
        let registry = super::default_registry();
        let families: [(&tag::Tag, &str); 5] = [
            (&tag::Block::MINECRAFT_DOORS, "DoorBlock"),
            (&tag::Block::MINECRAFT_TRAPDOORS, "TrapDoorBlock"),
            (&tag::Block::MINECRAFT_STAIRS, "StairBlock"),
            (&tag::Block::MINECRAFT_SLABS, "SlabBlock"),
            (&tag::Block::MINECRAFT_CHAINS, "ChainBlock"),
        ];
        let mut mismatches = Vec::new();
        for (family, expected) in families {
            for block in all_blocks().filter(|block| block.has_tag(family)) {
                let actual = behaviour_of(&registry, block);
                if actual != Some(expected) {
                    mismatches.push(format!("{}: {actual:?}, expected {expected}", block.name));
                }
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// Vanilla `BrushableBlock`, `CopperChestBlock`, `CopperGolemStatueBlock` and
    /// `TrappedChestBlock` are their own classes, not the falling or chest family.
    #[test]
    fn special_blocks_are_not_shadowed_by_broader_families() {
        let registry = super::default_registry();
        let mut expected: Vec<(&Block, &str)> = vec![
            (&Block::SUSPICIOUS_SAND, "BrushableBlock"),
            (&Block::SUSPICIOUS_GRAVEL, "BrushableBlock"),
            (&Block::TRAPPED_CHEST, "TrappedChestBlock"),
            (&Block::CHEST, "ChestBlock"),
        ];
        for block in all_blocks() {
            if block.has_tag(&tag::Block::MINECRAFT_COPPER_CHESTS) {
                expected.push((block, "CopperChestBlock"));
            }
            if block.has_tag(&tag::Block::MINECRAFT_COPPER_GOLEM_STATUES) {
                expected.push((block, "CopperGolemStatueBlock"));
            }
        }
        for (block, behaviour) in expected {
            assert_eq!(
                behaviour_of(&registry, block),
                Some(behaviour),
                "{} resolves to the wrong behaviour",
                block.name
            );
        }
    }

    /// Vanilla `shouldChangedStateKeepBlockEntity` is only true within `#copper_chests`
    /// and within `#copper_golem_statues`.
    #[test]
    fn only_copper_chests_and_statues_keep_block_entities_across_block_changes() {
        let registry = super::default_registry();
        let with_entity: Vec<&Block> = all_blocks().filter(|b| b.has_block_entity()).collect();
        let mut mismatches = Vec::new();
        for new in &with_entity {
            let behaviour = registry.get_pumpkin_block(new.id);
            for old in &with_entity {
                if new.id == old.id {
                    continue;
                }
                let both_in =
                    |family: &'static tag::Tag| new.has_tag(family) && old.has_tag(family);
                let expected = both_in(&tag::Block::MINECRAFT_COPPER_CHESTS)
                    || both_in(&tag::Block::MINECRAFT_COPPER_GOLEM_STATUES);
                let actual =
                    behaviour.is_some_and(|b| b.should_changed_state_keep_block_entity(old));
                if actual != expected {
                    mismatches.push(format!("{} -> {}: {actual}", old.name, new.name));
                }
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }
}
