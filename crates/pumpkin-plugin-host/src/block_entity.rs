use crate::{HostContext, HostResult, common::BlockPos, inventory::InventoryProvider};
use pumpkin_core::block::entities::furnace_like_block_entity::CookingBlockEntityBase;
use pumpkin_core::block::entities::{
    self,
    sign::{DyeColor as InternalDyeColor, Text as InternalText},
};
use pumpkin_macros::api;
use ref_cast::RefCast;
use std::sync::{Arc, atomic::Ordering};

pub const API_SINCE: &str = "0.1.0";

#[api(import = "common", name = "nbt-tree")]
pub type NbtInput = crate::item_stack::NbtInput;
#[api(import = "common", name = "nbt-tree")]
pub type NbtOutput = crate::item_stack::NbtOutput;

#[api(resource = "inventory")]
pub type Inventory = InventoryProvider;
#[api(resource = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;

#[api(resource = "block-entity")]
pub type ContainerBlockEntity = Container;
#[api(resource = "block-entity")]
pub type CommandBlockEntity = Arc<entities::command_block::CommandBlockEntity>;
#[api(resource = "block-entity")]
pub type SignBlockEntity = Arc<entities::sign::SignBlockEntity>;
#[api(resource = "block-entity")]
pub type HangingSignBlockEntity = Arc<entities::hanging_sign::HangingSignBlockEntity>;
#[api(resource = "block-entity")]
pub type BannerBlockEntity = Arc<entities::banner::BannerBlockEntity>;
#[api(resource = "block-entity")]
pub type BarrelBlockEntity = Arc<entities::barrel::BarrelBlockEntity>;
#[api(resource = "block-entity")]
pub type BeaconBlockEntity = Arc<entities::beacon::BeaconBlockEntity>;
#[api(resource = "block-entity")]
pub type BedBlockEntity = Arc<entities::bed::BedBlockEntity>;
#[api(resource = "block-entity")]
pub type BeehiveBlockEntity = Arc<entities::beehive::BeehiveBlockEntity>;
#[api(resource = "block-entity")]
pub type BellBlockEntity = Arc<entities::bell::BellBlockEntity>;
#[api(resource = "block-entity")]
pub type BlastingFurnaceBlockEntity = Arc<entities::blasting_furnace::BlastingFurnaceBlockEntity>;
#[api(resource = "block-entity")]
pub type BrewingStandBlockEntity = Arc<entities::brewing_stand::BrewingStandBlockEntity>;
#[api(resource = "block-entity")]
pub type BrushableBlockBlockEntity = Arc<entities::brushable_block::BrushableBlockBlockEntity>;
#[api(resource = "block-entity")]
pub type CalibratedSculkSensorBlockEntity =
    Arc<entities::calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity>;
#[api(resource = "block-entity")]
pub type CampfireBlockEntity = Arc<entities::campfire::CampfireBlockEntity>;
#[api(resource = "block-entity")]
pub type ChestBlockEntity = Arc<entities::chest::ChestBlockEntity>;
#[api(resource = "block-entity")]
pub type ChiseledBookshelfBlockEntity =
    Arc<entities::chiseled_bookshelf::ChiseledBookshelfBlockEntity>;
#[api(resource = "block-entity")]
pub type ComparatorBlockEntity = Arc<entities::comparator::ComparatorBlockEntity>;
#[api(resource = "block-entity")]
pub type ConduitBlockEntity = Arc<entities::conduit::ConduitBlockEntity>;
#[api(resource = "block-entity")]
pub type CopperGolemStatueBlockEntity =
    Arc<entities::copper_golem_statue::CopperGolemStatueBlockEntity>;
#[api(resource = "block-entity")]
pub type CrafterBlockEntity = Arc<entities::crafter::CrafterBlockEntity>;
#[api(resource = "block-entity")]
pub type CreakingHeartBlockEntity = Arc<entities::creaking_heart::CreakingHeartBlockEntity>;
#[api(resource = "block-entity")]
pub type DaylightDetectorBlockEntity =
    Arc<entities::daylight_detector::DaylightDetectorBlockEntity>;
#[api(resource = "block-entity")]
pub type DecoratedPotBlockEntity = Arc<entities::decorated_pot::DecoratedPotBlockEntity>;
#[api(resource = "block-entity")]
pub type DispenserBlockEntity = Arc<entities::dispenser::DispenserBlockEntity>;
#[api(resource = "block-entity")]
pub type DropperBlockEntity = Arc<entities::dropper::DropperBlockEntity>;
#[api(resource = "block-entity")]
pub type EnchantingTableBlockEntity = Arc<entities::enchanting_table::EnchantingTableBlockEntity>;
#[api(resource = "block-entity")]
pub type EndGatewayBlockEntity = Arc<entities::end_gateway::EndGatewayBlockEntity>;
#[api(resource = "block-entity")]
pub type EndPortalBlockEntity = Arc<entities::end_portal::EndPortalBlockEntity>;
#[api(resource = "block-entity")]
pub type EnderChestBlockEntity = Arc<entities::ender_chest::EnderChestBlockEntity>;
#[api(resource = "block-entity")]
pub type FurnaceBlockEntity = Arc<entities::furnace::FurnaceBlockEntity>;
#[api(resource = "block-entity")]
pub type HopperBlockEntity = Arc<entities::hopper::HopperBlockEntity>;
#[api(resource = "block-entity")]
pub type JigsawBlockEntity = Arc<entities::jigsaw_block::JigsawBlockEntity>;
#[api(resource = "block-entity")]
pub type JukeboxBlockEntity = Arc<entities::jukebox::JukeboxBlockEntity>;
#[api(resource = "block-entity")]
pub type LecternBlockEntity = Arc<entities::lectern::LecternBlockEntity>;
#[api(resource = "block-entity")]
pub type MapBlockEntity = Arc<entities::map::MapBlockEntity>;
#[api(resource = "block-entity")]
pub type MobSpawnerBlockEntity = Arc<entities::mob_spawner::MobSpawnerBlockEntity>;
#[api(resource = "block-entity")]
pub type PistonBlockEntity = Arc<entities::piston::PistonBlockEntity>;
#[api(resource = "block-entity")]
pub type PotentSulfurBlockEntity = Arc<entities::potent_sulfur::PotentSulfurBlockEntity>;
#[api(resource = "block-entity")]
pub type SculkCatalystBlockEntity = Arc<entities::sculk_catalyst::SculkCatalystBlockEntity>;
#[api(resource = "block-entity")]
pub type SculkSensorBlockEntity = Arc<entities::sculk_sensor::SculkSensorBlockEntity>;
#[api(resource = "block-entity")]
pub type SculkShriekerBlockEntity = Arc<entities::sculk_shrieker::SculkShriekerBlockEntity>;
#[api(resource = "block-entity")]
pub type ShelfBlockEntity = Arc<entities::shelf::ShelfBlockEntity>;
#[api(resource = "block-entity")]
pub type ShulkerBoxBlockEntity = Arc<entities::shulker_box::ShulkerBoxBlockEntity>;
#[api(resource = "block-entity")]
pub type SkullBlockEntity = Arc<entities::skull::SkullBlockEntity>;
#[api(resource = "block-entity")]
pub type SmokerBlockEntity = Arc<entities::smoker::SmokerBlockEntity>;
#[api(resource = "block-entity")]
pub type StructureBlockBlockEntity = Arc<entities::structure_block::StructureBlockBlockEntity>;
#[api(resource = "block-entity")]
pub type TestBlockBlockEntity = Arc<entities::test_block::TestBlockBlockEntity>;
#[api(resource = "block-entity")]
pub type TestInstanceBlockBlockEntity =
    Arc<entities::test_instance_block::TestInstanceBlockBlockEntity>;
#[api(resource = "block-entity")]
pub type TrappedChestBlockEntity = Arc<entities::trapped_chest::TrappedChestBlockEntity>;
#[api(resource = "block-entity")]
pub type TrialSpawnerBlockEntity = Arc<entities::trial_spawner::TrialSpawnerBlockEntity>;
#[api(resource = "block-entity")]
pub type VaultBlockEntity = Arc<entities::vault::VaultBlockEntity>;

#[api]
pub enum BlockEntityType {
    CommandBlockEntity(CommandBlockEntity),
    SignBlockEntity(SignBlockEntity),
    HangingSignBlockEntity(HangingSignBlockEntity),
    JukeboxBlockEntity(JukeboxBlockEntity),
    ChestBlockEntity(ChestBlockEntity),
    TrappedChestBlockEntity(TrappedChestBlockEntity),
    MobSpawnerBlockEntity(MobSpawnerBlockEntity),
    MapBlockEntity(MapBlockEntity),
    BannerBlockEntity(BannerBlockEntity),
    BarrelBlockEntity(BarrelBlockEntity),
    BeaconBlockEntity(BeaconBlockEntity),
    BedBlockEntity(BedBlockEntity),
    BeehiveBlockEntity(BeehiveBlockEntity),
    BellBlockEntity(BellBlockEntity),
    BlastingFurnaceBlockEntity(BlastingFurnaceBlockEntity),
    BrewingStandBlockEntity(BrewingStandBlockEntity),
    BrushableBlockBlockEntity(BrushableBlockBlockEntity),
    CalibratedSculkSensorBlockEntity(CalibratedSculkSensorBlockEntity),
    CampfireBlockEntity(CampfireBlockEntity),
    ChiseledBookshelfBlockEntity(ChiseledBookshelfBlockEntity),
    ComparatorBlockEntity(ComparatorBlockEntity),
    ConduitBlockEntity(ConduitBlockEntity),
    CopperGolemStatueBlockEntity(CopperGolemStatueBlockEntity),
    CrafterBlockEntity(CrafterBlockEntity),
    CreakingHeartBlockEntity(CreakingHeartBlockEntity),
    DaylightDetectorBlockEntity(DaylightDetectorBlockEntity),
    DecoratedPotBlockEntity(DecoratedPotBlockEntity),
    DispenserBlockEntity(DispenserBlockEntity),
    DropperBlockEntity(DropperBlockEntity),
    EnchantingTableBlockEntity(EnchantingTableBlockEntity),
    EndGatewayBlockEntity(EndGatewayBlockEntity),
    EndPortalBlockEntity(EndPortalBlockEntity),
    EnderChestBlockEntity(EnderChestBlockEntity),
    FurnaceBlockEntity(FurnaceBlockEntity),
    HopperBlockEntity(HopperBlockEntity),
    JigsawBlockEntity(JigsawBlockEntity),
    LecternBlockEntity(LecternBlockEntity),
    PistonBlockEntity(PistonBlockEntity),
    PotentSulfurBlockEntity(PotentSulfurBlockEntity),
    SculkCatalystBlockEntity(SculkCatalystBlockEntity),
    SculkSensorBlockEntity(SculkSensorBlockEntity),
    SculkShriekerBlockEntity(SculkShriekerBlockEntity),
    ShelfBlockEntity(ShelfBlockEntity),
    ShulkerBoxBlockEntity(ShulkerBoxBlockEntity),
    SkullBlockEntity(SkullBlockEntity),
    SmokerBlockEntity(SmokerBlockEntity),
    StructureBlockBlockEntity(StructureBlockBlockEntity),
    TestBlockBlockEntity(TestBlockBlockEntity),
    TestInstanceBlockBlockEntity(TestInstanceBlockBlockEntity),
    TrialSpawnerBlockEntity(TrialSpawnerBlockEntity),
    VaultBlockEntity(VaultBlockEntity),
    ContainerBlockEntity(ContainerBlockEntity),
}

impl BlockEntityType {
    #[expect(
        unused_assignments,
        reason = "the tail of the macro output puts the Arc back into the `be` variable"
    )]
    #[must_use]
    pub fn from_entity(block_entity: Arc<dyn entities::BlockEntity>) -> Option<Self> {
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
            entities::command_block::CommandBlockEntity => CommandBlockEntity,
            entities::sign::SignBlockEntity => SignBlockEntity,
            entities::hanging_sign::HangingSignBlockEntity => HangingSignBlockEntity,
            entities::jukebox::JukeboxBlockEntity => JukeboxBlockEntity,
            entities::chest::ChestBlockEntity => ChestBlockEntity,
            entities::trapped_chest::TrappedChestBlockEntity => TrappedChestBlockEntity,
            entities::mob_spawner::MobSpawnerBlockEntity => MobSpawnerBlockEntity,
            entities::map::MapBlockEntity => MapBlockEntity,
            entities::banner::BannerBlockEntity => BannerBlockEntity,
            entities::barrel::BarrelBlockEntity => BarrelBlockEntity,
            entities::beacon::BeaconBlockEntity => BeaconBlockEntity,
            entities::bed::BedBlockEntity => BedBlockEntity,
            entities::beehive::BeehiveBlockEntity => BeehiveBlockEntity,
            entities::bell::BellBlockEntity => BellBlockEntity,
            entities::blasting_furnace::BlastingFurnaceBlockEntity => BlastingFurnaceBlockEntity,
            entities::brewing_stand::BrewingStandBlockEntity => BrewingStandBlockEntity,
            entities::brushable_block::BrushableBlockBlockEntity => BrushableBlockBlockEntity,
            entities::calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity => CalibratedSculkSensorBlockEntity,
            entities::campfire::CampfireBlockEntity => CampfireBlockEntity,
            entities::chiseled_bookshelf::ChiseledBookshelfBlockEntity => ChiseledBookshelfBlockEntity,
            entities::comparator::ComparatorBlockEntity => ComparatorBlockEntity,
            entities::conduit::ConduitBlockEntity => ConduitBlockEntity,
            entities::copper_golem_statue::CopperGolemStatueBlockEntity => CopperGolemStatueBlockEntity,
            entities::crafter::CrafterBlockEntity => CrafterBlockEntity,
            entities::creaking_heart::CreakingHeartBlockEntity => CreakingHeartBlockEntity,
            entities::daylight_detector::DaylightDetectorBlockEntity => DaylightDetectorBlockEntity,
            entities::decorated_pot::DecoratedPotBlockEntity => DecoratedPotBlockEntity,
            entities::dispenser::DispenserBlockEntity => DispenserBlockEntity,
            entities::dropper::DropperBlockEntity => DropperBlockEntity,
            entities::enchanting_table::EnchantingTableBlockEntity => EnchantingTableBlockEntity,
            entities::end_gateway::EndGatewayBlockEntity => EndGatewayBlockEntity,
            entities::end_portal::EndPortalBlockEntity => EndPortalBlockEntity,
            entities::ender_chest::EnderChestBlockEntity => EnderChestBlockEntity,
            entities::furnace::FurnaceBlockEntity => FurnaceBlockEntity,
            entities::hopper::HopperBlockEntity => HopperBlockEntity,
            entities::jigsaw_block::JigsawBlockEntity => JigsawBlockEntity,
            entities::lectern::LecternBlockEntity => LecternBlockEntity,
            entities::piston::PistonBlockEntity => PistonBlockEntity,
            entities::potent_sulfur::PotentSulfurBlockEntity => PotentSulfurBlockEntity,
            entities::sculk_catalyst::SculkCatalystBlockEntity => SculkCatalystBlockEntity,
            entities::sculk_sensor::SculkSensorBlockEntity => SculkSensorBlockEntity,
            entities::sculk_shrieker::SculkShriekerBlockEntity => SculkShriekerBlockEntity,
            entities::shelf::ShelfBlockEntity => ShelfBlockEntity,
            entities::shulker_box::ShulkerBoxBlockEntity => ShulkerBoxBlockEntity,
            entities::skull::SkullBlockEntity => SkullBlockEntity,
            entities::smoker::SmokerBlockEntity => SmokerBlockEntity,
            entities::structure_block::StructureBlockBlockEntity => StructureBlockBlockEntity,
            entities::test_block::TestBlockBlockEntity => TestBlockBlockEntity,
            entities::test_instance_block::TestInstanceBlockBlockEntity => TestInstanceBlockBlockEntity,
            entities::trial_spawner::TrialSpawnerBlockEntity => TrialSpawnerBlockEntity,
            entities::vault::VaultBlockEntity => VaultBlockEntity,
        }

        None
    }
}

#[api(mirror = "InternalDyeColor")]
#[derive(Clone, Copy)]
pub enum DyeColor {
    White,
    Orange,
    Magenta,
    LightBlue,
    Yellow,
    Lime,
    Pink,
    Gray,
    LightGray,
    Cyan,
    Purple,
    Blue,
    Brown,
    Green,
    Red,
    Black,
}

#[api]
pub struct SignText {
    pub messages: Vec<String>,
    pub color: DyeColor,
    pub has_glowing_text: bool,
}

fn to_sign_text(text: &InternalText) -> SignText {
    SignText {
        messages: text
            .messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .map(str::into_string)
            .to_vec(),
        color: text.get_color().into(),
        has_glowing_text: text.has_glowing_text.load(Ordering::Relaxed),
    }
}

fn update_sign_text(target: &InternalText, text: SignText) {
    let mut messages = [String::new(), String::new(), String::new(), String::new()];
    for (i, msg) in text.messages.into_iter().take(4).enumerate() {
        messages[i] = msg;
    }
    let new_text = InternalText::from(pumpkin_nbt::tag::NbtTag::Compound({
        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
        nbt.put_bool("has_glowing_text", text.has_glowing_text);
        nbt.put_string(
            "color",
            InternalDyeColor::from(text.color).name().to_owned(),
        );
        nbt.put_list(
            "messages",
            messages
                .into_iter()
                .map(|s| pumpkin_nbt::tag::NbtTag::String(s.into()))
                .collect(),
        );
        nbt
    }));
    target.has_glowing_text.store(
        new_text.has_glowing_text.load(Ordering::Relaxed),
        Ordering::Relaxed,
    );
    target.set_color(new_text.get_color());
    target
        .messages
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone_from(
            &new_text
                .messages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct BlockEntity(pub Arc<dyn entities::BlockEntity>);

impl<'a> From<&'a Arc<dyn entities::BlockEntity>> for &'a BlockEntity {
    fn from(entity: &'a Arc<dyn entities::BlockEntity>) -> Self {
        BlockEntity::ref_cast(entity)
    }
}

#[api(resource = "block-entity", mapped)]
impl BlockEntity {
    #[must_use]
    pub fn resource_location(&self) -> String {
        self.0.resource_location().to_owned()
    }

    #[must_use]
    pub fn get_position(&self) -> BlockPos {
        let pos = self.0.get_position();
        BlockPos {
            x: pos.0.x,
            y: pos.0.y,
            z: pos.0.z,
        }
    }

    #[must_use]
    pub fn get_id(&self) -> u32 {
        self.0.get_id()
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.0.is_dirty()
    }

    pub fn clear_dirty(&self) {
        self.0.clear_dirty();
    }

    /// Sets a namespaced custom data value on this block entity.
    pub fn set_custom_data(
        &self,
        ctx: &HostContext<'_>,
        namespace: &str,
        key: &str,
        value: NbtInput,
    ) -> HostResult<(), String> {
        let pos = self.0.get_position();
        let tag = value?;
        if let Some(server) = ctx.server {
            for world in server.worlds.load().iter() {
                if world
                    .block_entities
                    .get(&pos.chunk_position())
                    .is_some_and(|m| m.contains_key(&pos))
                {
                    world.set_block_entity_custom_data(&pos, namespace, key, tag);
                    return Ok(());
                }
            }
            if let Some(world) = server.worlds.load().first() {
                world.set_block_entity_custom_data(&pos, namespace, key, tag);
            }
        }
        Ok(())
    }

    /// Returns a namespaced custom data value from this block entity, if set.
    #[must_use]
    pub fn get_custom_data(
        &self,
        ctx: &HostContext<'_>,
        namespace: &str,
        key: &str,
    ) -> Option<NbtOutput> {
        let pos = self.0.get_position();
        if let Some(server) = ctx.server {
            for world in server.worlds.load().iter() {
                if let Some(tag) = world.get_block_entity_custom_data(&pos, namespace, key) {
                    return Some(tag);
                }
            }
        }
        None
    }

    /// Removes a namespaced custom data value from this block entity.
    pub fn remove_custom_data(&self, ctx: &HostContext<'_>, namespace: &str, key: &str) {
        let pos = self.0.get_position();
        if let Some(server) = ctx.server {
            for world in server.worlds.load().iter() {
                world.remove_block_entity_custom_data(&pos, namespace, key);
            }
        }
    }

    /// Returns whether this block entity has a namespaced custom data value.
    #[must_use]
    pub fn has_custom_data(&self, ctx: &HostContext<'_>, namespace: &str, key: &str) -> bool {
        let pos = self.0.get_position();
        if let Some(server) = ctx.server {
            for world in server.worlds.load().iter() {
                if world.has_block_entity_custom_data(&pos, namespace, key) {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Clone)]
pub struct Container {
    pub provider: Arc<dyn entities::BlockEntity>,
    pub inventory: Arc<dyn pumpkin_inventory::Inventory>,
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct ContainerBlockEntityView(pub Container);

impl<'a> From<&'a Container> for &'a ContainerBlockEntityView {
    fn from(entity: &'a Container) -> Self {
        ContainerBlockEntityView::ref_cast(entity)
    }
}

#[api(resource = "container-block-entity", mapped)]
impl ContainerBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.provider.clone())
    }

    /// Returns the generic inventory handle for this container.
    #[must_use]
    pub fn get_inventory(&self) -> Inventory {
        InventoryProvider::Generic(self.0.inventory.clone())
    }

    #[must_use]
    pub fn get_size(&self) -> u32 {
        self.0.inventory.size() as u32
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.inventory.is_empty()
    }

    #[must_use]
    pub fn get_stack(&self, slot: u32) -> Option<ItemStack> {
        let stack = self.0.inventory.get_stack(slot as usize);
        (!stack.is_empty()).then(|| Arc::new(tokio::sync::Mutex::new(stack)))
    }

    pub async fn set_stack(&self, slot: u32, stack: Option<ItemStack>) {
        let stack = match stack {
            Some(stack) => stack.lock().await.clone(),
            None => pumpkin_data::item_stack::ItemStack::EMPTY.clone(),
        };
        self.0.inventory.set_stack(slot as usize, stack);
    }

    #[must_use]
    pub fn remove_stack(&self, slot: u32) -> Option<ItemStack> {
        let removed = self.0.inventory.remove_stack(slot as usize);
        (!removed.is_empty()).then(|| Arc::new(tokio::sync::Mutex::new(removed)))
    }

    pub fn clear(&self) {
        self.0.inventory.clear();
    }
}

/// A typed view borrows the table's Arc. Only returning a new handle clones it.
#[derive(RefCast)]
#[repr(transparent)]
pub struct View<T>(pub Arc<T>);

impl<'a, T> From<&'a Arc<T>> for &'a View<T> {
    fn from(entity: &'a Arc<T>) -> Self {
        View::ref_cast(entity)
    }
}

impl<T: entities::BlockEntity> View<T> {
    fn container(&self) -> HostResult<ContainerBlockEntity> {
        let provider: Arc<dyn entities::BlockEntity> = self.0.clone();
        let inventory = self
            .0
            .clone()
            .get_inventory()
            .ok_or("Block entity inventory not available")?;
        Ok(Container {
            provider,
            inventory,
        })
    }
}

pub type CommandBlockEntityView = View<entities::command_block::CommandBlockEntity>;

#[api(resource = "command-block-entity", mapped)]
impl CommandBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn last_output(&self) -> String {
        self.0
            .last_output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn track_output(&self) -> bool {
        self.0.track_output.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn success_count(&self) -> u32 {
        self.0.success_count.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn command(&self) -> String {
        self.0
            .command
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn auto(&self) -> bool {
        self.0.auto.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn condition_met(&self) -> bool {
        self.0.condition_met.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn powered(&self) -> bool {
        self.0.powered.load(Ordering::Relaxed)
    }
}

pub type SignBlockEntityView = View<entities::sign::SignBlockEntity>;

#[api(resource = "sign-block-entity", mapped)]
impl SignBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_front_text(&self) -> SignText {
        to_sign_text(&self.0.front_text)
    }

    pub fn set_front_text(&self, text: SignText) {
        update_sign_text(&self.0.front_text, text);
    }

    #[must_use]
    pub fn get_back_text(&self) -> SignText {
        to_sign_text(&self.0.back_text)
    }

    pub fn set_back_text(&self, text: SignText) {
        update_sign_text(&self.0.back_text, text);
    }

    #[must_use]
    pub fn is_waxed(&self) -> bool {
        self.0.is_waxed.load(Ordering::Relaxed)
    }

    pub fn set_waxed(&self, waxed: bool) {
        self.0.is_waxed.store(waxed, Ordering::Relaxed);
    }
}

pub type HangingSignBlockEntityView = View<entities::hanging_sign::HangingSignBlockEntity>;

#[api(resource = "hanging-sign-block-entity", mapped)]
impl HangingSignBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_front_text(&self) -> SignText {
        to_sign_text(&self.0.front_text)
    }

    pub fn set_front_text(&self, text: SignText) {
        update_sign_text(&self.0.front_text, text);
    }

    #[must_use]
    pub fn get_back_text(&self) -> SignText {
        to_sign_text(&self.0.back_text)
    }

    pub fn set_back_text(&self, text: SignText) {
        update_sign_text(&self.0.back_text, text);
    }

    #[must_use]
    pub fn is_waxed(&self) -> bool {
        self.0.is_waxed.load(Ordering::Relaxed)
    }

    pub fn set_waxed(&self, waxed: bool) {
        self.0.is_waxed.store(waxed, Ordering::Relaxed);
    }
}

pub type BannerBlockEntityView = View<entities::banner::BannerBlockEntity>;

#[api(resource = "banner-block-entity", mapped)]
impl BannerBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_custom_name(&self) -> Option<String> {
        self.0
            .custom_name
            .try_lock()
            .ok()
            .and_then(|value| value.clone())
    }
}

pub type BarrelBlockEntityView = View<entities::barrel::BarrelBlockEntity>;

#[api(resource = "barrel-block-entity", mapped)]
impl BarrelBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub const fn viewer_count(&self) -> u32 {
        0
    }
}

pub type BeaconBlockEntityView = View<entities::beacon::BeaconBlockEntity>;

#[api(resource = "beacon-block-entity", mapped)]
impl BeaconBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_primary_effect(&self) -> i32 {
        self.0.primary_effect.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn get_secondary_effect(&self) -> i32 {
        self.0.secondary_effect.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn get_levels(&self) -> i32 {
        self.0.levels.load(Ordering::Relaxed)
    }
}

pub type BedBlockEntityView = View<entities::bed::BedBlockEntity>;

#[api(resource = "bed-block-entity", mapped)]
impl BedBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type BeehiveBlockEntityView = View<entities::beehive::BeehiveBlockEntity>;

#[api(resource = "beehive-block-entity", mapped)]
impl BeehiveBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_bee_count(&self) -> u32 {
        self.0
            .bees
            .try_lock()
            .ok()
            .and_then(|bees| bees.as_ref().map(|v| v.len() as u32))
            .unwrap_or_default()
    }
}

pub type BellBlockEntityView = View<entities::bell::BellBlockEntity>;

#[api(resource = "bell-block-entity", mapped)]
impl BellBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn is_ringing(&self) -> bool {
        self.0.ringing.load()
    }

    #[must_use]
    pub fn get_ring_ticks(&self) -> i32 {
        self.0.ring_ticks.load()
    }
}

pub type BlastingFurnaceBlockEntityView =
    View<entities::blasting_furnace::BlastingFurnaceBlockEntity>;

#[api(resource = "blasting-furnace-block-entity", mapped)]
impl BlastingFurnaceBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_cooking_time_spent(&self) -> u16 {
        self.0.get_cooking_time_spent()
    }

    #[must_use]
    pub fn get_cooking_total_time(&self) -> u16 {
        self.0.get_cooking_total_time()
    }

    #[must_use]
    pub fn get_lit_time_remaining(&self) -> u16 {
        self.0.get_lit_time_remaining()
    }

    #[must_use]
    pub fn get_lit_total_time(&self) -> u16 {
        self.0.get_lit_total_time()
    }

    #[must_use]
    pub fn is_burning(&self) -> bool {
        self.0.is_burning()
    }
}

pub type BrewingStandBlockEntityView = View<entities::brewing_stand::BrewingStandBlockEntity>;

#[api(resource = "brewing-stand-block-entity", mapped)]
impl BrewingStandBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_brew_time(&self) -> i32 {
        self.0.brew_time.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn get_fuel(&self) -> i32 {
        self.0.fuel.load(Ordering::Relaxed)
    }
}

pub type BrushableBlockBlockEntityView = View<entities::brushable_block::BrushableBlockBlockEntity>;

#[api(resource = "brushable-block-block-entity", mapped)]
impl BrushableBlockBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type CalibratedSculkSensorBlockEntityView =
    View<entities::calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity>;

#[api(resource = "calibrated-sculk-sensor-block-entity", mapped)]
impl CalibratedSculkSensorBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type CampfireBlockEntityView = View<entities::campfire::CampfireBlockEntity>;

#[api(resource = "campfire-block-entity", mapped)]
impl CampfireBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }
}

pub type ChestBlockEntityView = View<entities::chest::ChestBlockEntity>;

#[api(resource = "chest-block-entity", mapped)]
impl ChestBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn viewer_count(&self) -> u32 {
        u32::from(self.0.get_viewer_count())
    }
}

pub type ChiseledBookshelfBlockEntityView =
    View<entities::chiseled_bookshelf::ChiseledBookshelfBlockEntity>;

#[api(resource = "chiseled-bookshelf-block-entity", mapped)]
impl ChiseledBookshelfBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_last_interacted_slot(&self) -> i8 {
        self.0.last_interacted_slot.load(Ordering::Relaxed)
    }
}

pub type ComparatorBlockEntityView = View<entities::comparator::ComparatorBlockEntity>;

#[api(resource = "comparator-block-entity", mapped)]
impl ComparatorBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_output_signal(&self) -> u8 {
        self.0.output_signal.load(Ordering::Relaxed)
    }
}

pub type ConduitBlockEntityView = View<entities::conduit::ConduitBlockEntity>;

#[api(resource = "conduit-block-entity", mapped)]
impl ConduitBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type CopperGolemStatueBlockEntityView =
    View<entities::copper_golem_statue::CopperGolemStatueBlockEntity>;

#[api(resource = "copper-golem-statue-block-entity", mapped)]
impl CopperGolemStatueBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type CrafterBlockEntityView = View<entities::crafter::CrafterBlockEntity>;

#[api(resource = "crafter-block-entity", mapped)]
impl CrafterBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_crafting_ticks_remaining(&self) -> i32 {
        self.0.crafting_ticks_remaining.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_triggered(&self) -> bool {
        self.0.triggered.load(Ordering::Relaxed)
    }
}

pub type CreakingHeartBlockEntityView = View<entities::creaking_heart::CreakingHeartBlockEntity>;

#[api(resource = "creaking-heart-block-entity", mapped)]
impl CreakingHeartBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_creaking_uuid(&self) -> Option<String> {
        self.0.creaking_uuid().map(|uuid| uuid.to_string())
    }
}

pub type DaylightDetectorBlockEntityView =
    View<entities::daylight_detector::DaylightDetectorBlockEntity>;

#[api(resource = "daylight-detector-block-entity", mapped)]
impl DaylightDetectorBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type DecoratedPotBlockEntityView = View<entities::decorated_pot::DecoratedPotBlockEntity>;

#[api(resource = "decorated-pot-block-entity", mapped)]
impl DecoratedPotBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type DispenserBlockEntityView = View<entities::dispenser::DispenserBlockEntity>;

#[api(resource = "dispenser-block-entity", mapped)]
impl DispenserBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }
}

pub type DropperBlockEntityView = View<entities::dropper::DropperBlockEntity>;

#[api(resource = "dropper-block-entity", mapped)]
impl DropperBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }
}

pub type EnchantingTableBlockEntityView =
    View<entities::enchanting_table::EnchantingTableBlockEntity>;

#[api(resource = "enchanting-table-block-entity", mapped)]
impl EnchantingTableBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type EndGatewayBlockEntityView = View<entities::end_gateway::EndGatewayBlockEntity>;

#[api(resource = "end-gateway-block-entity", mapped)]
impl EndGatewayBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_age(&self) -> i64 {
        self.0.age.try_lock().map_or(0, |age| *age)
    }

    #[must_use]
    pub fn is_exact_teleport(&self) -> bool {
        self.0.exact_teleport.try_lock().is_ok_and(|flag| *flag)
    }
}

pub type EndPortalBlockEntityView = View<entities::end_portal::EndPortalBlockEntity>;

#[api(resource = "end-portal-block-entity", mapped)]
impl EndPortalBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type EnderChestBlockEntityView = View<entities::ender_chest::EnderChestBlockEntity>;

#[api(resource = "ender-chest-block-entity", mapped)]
impl EnderChestBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub const fn viewer_count(&self) -> u32 {
        0
    }
}

pub type FurnaceBlockEntityView = View<entities::furnace::FurnaceBlockEntity>;

#[api(resource = "furnace-block-entity", mapped)]
impl FurnaceBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_cooking_time_spent(&self) -> u16 {
        self.0.get_cooking_time_spent()
    }

    #[must_use]
    pub fn get_cooking_total_time(&self) -> u16 {
        self.0.get_cooking_total_time()
    }

    #[must_use]
    pub fn get_lit_time_remaining(&self) -> u16 {
        self.0.get_lit_time_remaining()
    }

    #[must_use]
    pub fn get_lit_total_time(&self) -> u16 {
        self.0.get_lit_total_time()
    }

    #[must_use]
    pub fn is_burning(&self) -> bool {
        self.0.is_burning()
    }
}

pub type HopperBlockEntityView = View<entities::hopper::HopperBlockEntity>;

#[api(resource = "hopper-block-entity", mapped)]
impl HopperBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_cooldown(&self) -> i32 {
        self.0.cooldown_time.load(Ordering::Relaxed)
    }
}

pub type JigsawBlockEntityView = View<entities::jigsaw_block::JigsawBlockEntity>;

#[api(resource = "jigsaw-block-entity", mapped)]
impl JigsawBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_name(&self) -> String {
        self.0
            .name
            .try_lock()
            .map_or_else(|_| String::new(), |value| value.clone())
    }

    #[must_use]
    pub fn get_target(&self) -> String {
        self.0
            .target
            .try_lock()
            .map_or_else(|_| String::new(), |value| value.clone())
    }

    #[must_use]
    pub fn get_pool(&self) -> String {
        self.0
            .pool
            .try_lock()
            .map_or_else(|_| String::new(), |value| value.clone())
    }

    #[must_use]
    pub fn get_final_state(&self) -> String {
        self.0
            .final_state
            .try_lock()
            .map_or_else(|_| String::new(), |value| value.clone())
    }

    #[must_use]
    pub fn get_selection_priority(&self) -> i32 {
        self.0.selection_priority.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn get_placement_priority(&self) -> i32 {
        self.0.placement_priority.load(Ordering::Relaxed)
    }
}

pub type JukeboxBlockEntityView = View<entities::jukebox::JukeboxBlockEntity>;

#[api(resource = "jukebox-block-entity", mapped)]
impl JukeboxBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.0.is_playing()
    }

    pub fn stop_playing(&self) {
        self.0.stop_playing();
    }

    pub fn start_playing(&self, length_in_ticks: u64) {
        self.0.start_playing(length_in_ticks);
    }
}

pub type LecternBlockEntityView = View<entities::lectern::LecternBlockEntity>;

#[api(resource = "lectern-block-entity", mapped)]
impl LecternBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_page(&self) -> u32 {
        self.0.page.load(Ordering::Relaxed) as u32
    }
}

pub type MapBlockEntityView = View<entities::map::MapBlockEntity>;

#[api(resource = "map-block-entity", mapped)]
impl MapBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_map_id(&self) -> i32 {
        self.0.get_map_id()
    }

    pub fn set_map_id(&self, map_id: i32) {
        self.0.set_map_id(map_id);
    }

    #[must_use]
    pub fn get_colors(&self) -> Vec<u8> {
        self.0.get_colors()
    }

    pub fn set_colors(&self, colors: &[u8]) {
        self.0.set_colors(colors);
    }

    pub fn set_pixel(&self, x: u32, y: u32, color: u8) {
        self.0.set_pixel(x as usize, y as usize, color);
    }

    #[must_use]
    pub fn get_pixel(&self, x: u32, y: u32) -> u8 {
        self.0.get_pixel(x as usize, y as usize)
    }

    pub fn update(&self, ctx: &HostContext<'_>) -> HostResult<()> {
        let server = ctx.server.ok_or("Server context not set")?;
        self.0.broadcast_map_data(server);
        Ok(())
    }

    pub fn stream_frame(&self, ctx: &HostContext<'_>, frame_data: &[u8]) {
        self.0.stream_frame(frame_data, ctx.server.map(Arc::as_ref));
    }
}

pub type MobSpawnerBlockEntityView = View<entities::mob_spawner::MobSpawnerBlockEntity>;

#[api(resource = "mob-spawner-block-entity", mapped)]
impl MobSpawnerBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_spawn_count(&self) -> i32 {
        self.0.spawn_count
    }

    #[must_use]
    pub fn get_spawn_range(&self) -> i32 {
        self.0.spawn_range
    }

    #[must_use]
    pub fn get_delay(&self) -> i32 {
        self.0.delay.load(Ordering::Relaxed)
    }
}

pub type PistonBlockEntityView = View<entities::piston::PistonBlockEntity>;

#[api(resource = "piston-block-entity", mapped)]
impl PistonBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_progress(&self) -> f32 {
        self.0.current_progress.load()
    }

    #[must_use]
    pub fn is_extending(&self) -> bool {
        self.0.extending
    }

    #[must_use]
    pub fn is_source(&self) -> bool {
        self.0.source
    }
}

pub type PotentSulfurBlockEntityView = View<entities::potent_sulfur::PotentSulfurBlockEntity>;

#[api(resource = "potent-sulfur-block-entity", mapped)]
impl PotentSulfurBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type SculkCatalystBlockEntityView = View<entities::sculk_catalyst::SculkCatalystBlockEntity>;

#[api(resource = "sculk-catalyst-block-entity", mapped)]
impl SculkCatalystBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type SculkSensorBlockEntityView = View<entities::sculk_sensor::SculkSensorBlockEntity>;

#[api(resource = "sculk-sensor-block-entity", mapped)]
impl SculkSensorBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type SculkShriekerBlockEntityView = View<entities::sculk_shrieker::SculkShriekerBlockEntity>;

#[api(resource = "sculk-shrieker-block-entity", mapped)]
impl SculkShriekerBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_warning_level(&self) -> i32 {
        self.0.warning_level.try_lock().map_or(0, |level| *level)
    }
}

pub type ShelfBlockEntityView = View<entities::shelf::ShelfBlockEntity>;

#[api(resource = "shelf-block-entity", mapped)]
impl ShelfBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }
}

pub type ShulkerBoxBlockEntityView = View<entities::shulker_box::ShulkerBoxBlockEntity>;

#[api(resource = "shulker-box-block-entity", mapped)]
impl ShulkerBoxBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub const fn viewer_count(&self) -> u32 {
        0
    }
}

pub type SkullBlockEntityView = View<entities::skull::SkullBlockEntity>;

#[api(resource = "skull-block-entity", mapped)]
impl SkullBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_note_block_sound(&self) -> Option<String> {
        self.0
            .note_block_sound
            .try_lock()
            .ok()
            .and_then(|value| value.clone())
    }
}

pub type SmokerBlockEntityView = View<entities::smoker::SmokerBlockEntity>;

#[api(resource = "smoker-block-entity", mapped)]
impl SmokerBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn get_cooking_time_spent(&self) -> u16 {
        self.0.get_cooking_time_spent()
    }

    #[must_use]
    pub fn get_cooking_total_time(&self) -> u16 {
        self.0.get_cooking_total_time()
    }

    #[must_use]
    pub fn get_lit_time_remaining(&self) -> u16 {
        self.0.get_lit_time_remaining()
    }

    #[must_use]
    pub fn get_lit_total_time(&self) -> u16 {
        self.0.get_lit_total_time()
    }

    #[must_use]
    pub fn is_burning(&self) -> bool {
        self.0.is_burning()
    }
}

pub type StructureBlockBlockEntityView = View<entities::structure_block::StructureBlockBlockEntity>;

#[api(resource = "structure-block-block-entity", mapped)]
impl StructureBlockBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    #[must_use]
    pub fn get_name(&self) -> String {
        self.0
            .name
            .try_lock()
            .map_or_else(|_| String::new(), |value| value.clone())
    }

    #[must_use]
    pub fn get_author(&self) -> String {
        self.0
            .author
            .try_lock()
            .map_or_else(|_| String::new(), |value| value.clone())
    }

    #[must_use]
    pub fn get_mode(&self) -> String {
        self.0
            .mode
            .try_lock()
            .map_or_else(|_| String::new(), |value| value.clone())
    }

    #[must_use]
    pub fn get_integrity(&self) -> f32 {
        self.0.integrity.try_lock().map_or(1.0, |value| *value)
    }

    #[must_use]
    pub fn get_seed(&self) -> i64 {
        self.0.seed.try_lock().map_or(0, |seed| *seed)
    }
}

pub type TestBlockBlockEntityView = View<entities::test_block::TestBlockBlockEntity>;

#[api(resource = "test-block-block-entity", mapped)]
impl TestBlockBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type TestInstanceBlockBlockEntityView =
    View<entities::test_instance_block::TestInstanceBlockBlockEntity>;

#[api(resource = "test-instance-block-block-entity", mapped)]
impl TestInstanceBlockBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type TrappedChestBlockEntityView = View<entities::trapped_chest::TrappedChestBlockEntity>;

#[api(resource = "trapped-chest-block-entity", mapped)]
impl TrappedChestBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }

    pub fn get_container(&self) -> HostResult<ContainerBlockEntity> {
        self.container()
    }

    #[must_use]
    pub fn viewer_count(&self) -> u32 {
        u32::from(self.0.get_viewer_count())
    }
}

pub type TrialSpawnerBlockEntityView = View<entities::trial_spawner::TrialSpawnerBlockEntity>;

#[api(resource = "trial-spawner-block-entity", mapped)]
impl TrialSpawnerBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}

pub type VaultBlockEntityView = View<entities::vault::VaultBlockEntity>;

#[api(resource = "vault-block-entity", mapped)]
impl VaultBlockEntityView {
    #[must_use]
    pub fn get_block_entity(&self) -> BlockEntity {
        BlockEntity(self.0.clone())
    }
}
