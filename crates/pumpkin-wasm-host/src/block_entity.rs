use crate::pumpkin::plugin::block_entity::BlockEntityType;
use crate::pumpkin::plugin::common::BlockPos as WitBlockPos;
use crate::state::PluginHostState;
use pumpkin_plugin_host::world::BlockEntityVariant;

impl From<pumpkin_util::math::position::BlockPos> for WitBlockPos {
    fn from(pos: pumpkin_util::math::position::BlockPos) -> Self {
        Self {
            x: pos.0.x,
            y: pos.0.y,
            z: pos.0.z,
        }
    }
}

macro_rules! block_entity_variants {
    ($($variant:ident),+ $(,)?) => {
        impl BlockEntityType {
            pub(crate) fn from_host(
                state: &mut PluginHostState,
                entity: BlockEntityVariant,
            ) -> wasmtime::Result<Self> {
                match entity {
                    $(BlockEntityVariant::$variant(typed) => Ok(Self::$variant(state.add(typed)?)),)+
                }
            }
        }
    };
}

block_entity_variants! {
    CommandBlockEntity,
    SignBlockEntity,
    HangingSignBlockEntity,
    JukeboxBlockEntity,
    ChestBlockEntity,
    TrappedChestBlockEntity,
    MobSpawnerBlockEntity,
    MapBlockEntity,
    BannerBlockEntity,
    BarrelBlockEntity,
    BeaconBlockEntity,
    BedBlockEntity,
    BeehiveBlockEntity,
    BellBlockEntity,
    BlastingFurnaceBlockEntity,
    BrewingStandBlockEntity,
    BrushableBlockBlockEntity,
    CalibratedSculkSensorBlockEntity,
    CampfireBlockEntity,
    ChiseledBookshelfBlockEntity,
    ComparatorBlockEntity,
    ConduitBlockEntity,
    CopperGolemStatueBlockEntity,
    CrafterBlockEntity,
    CreakingHeartBlockEntity,
    DaylightDetectorBlockEntity,
    DecoratedPotBlockEntity,
    DispenserBlockEntity,
    DropperBlockEntity,
    EnchantingTableBlockEntity,
    EndGatewayBlockEntity,
    EndPortalBlockEntity,
    EnderChestBlockEntity,
    FurnaceBlockEntity,
    HopperBlockEntity,
    JigsawBlockEntity,
    LecternBlockEntity,
    PistonBlockEntity,
    PotentSulfurBlockEntity,
    SculkCatalystBlockEntity,
    SculkSensorBlockEntity,
    SculkShriekerBlockEntity,
    ShelfBlockEntity,
    ShulkerBoxBlockEntity,
    SkullBlockEntity,
    SmokerBlockEntity,
    StructureBlockBlockEntity,
    TestBlockBlockEntity,
    TestInstanceBlockBlockEntity,
    TrialSpawnerBlockEntity,
    VaultBlockEntity,
}
