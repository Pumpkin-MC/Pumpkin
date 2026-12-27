use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, AtomicI32, Ordering},
};

use pumpkin_data::{
    Block,
    data_component_impl::IDSetContent,
    dye_color::DyeColor,
    effect::StatusEffect,
    item_stack::ItemStack,
    potion::Effect,
    sound::{Sound, SoundCategory},
    tag::{self, Taggable},
};
use pumpkin_inventory::{
    beacon_screen_handler::BeaconAccess, screen_handler::InventoryPlayer,
    window_property::PropertyDelegate,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos};
use pumpkin_world::chunk::ChunkHeightmapType;

use super::{BlockEntity, ContainerMetadata};
use crate::{
    entity::player::{Player, advancement::trigger::AdvancementTrigger},
    world::World,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeamSection {
    pub color: u32,
    pub height: i32,
}

#[derive(Default)]
struct BeamScan {
    last_check_y: i32,
    checking: Vec<BeamSection>,
    completed: Vec<BeamSection>,
}

impl BeamScan {
    fn beam_color(block: &Block) -> Option<u32> {
        let dye = if block == &Block::BEACON {
            DyeColor::White
        } else {
            let name = block
                .name
                .strip_suffix("_stained_glass")
                .or_else(|| block.name.strip_suffix("_stained_glass_pane"))?;
            DyeColor::by_name(name)?
        };
        Some(0xff00_0000 | dye.texture_diffuse_color())
    }

    fn add_color(&mut self, mut color: u32) {
        if self.checking.len() > 1
            && let Some(last) = self.checking.last_mut()
        {
            if last.color == color {
                last.height += 1;
                return;
            }
            let previous = last.color.to_be_bytes();
            let mut channels = color.to_be_bytes();
            for (channel, other) in channels.iter_mut().zip(previous) {
                *channel = u8::midpoint(*channel, other);
            }
            color = u32::from_be_bytes(channels);
        }
        self.checking.push(BeamSection { color, height: 1 });
    }

    fn advance(&mut self, world: &World, pos: BlockPos) -> bool {
        let p = pos.0;
        // Pumpkin stores the highest occupied Y. Level.getHeight returns the first free Y.
        let top = world.get_heightmap_height(ChunkHeightmapType::WorldSurface, p.x, p.z) + 1;
        let start = (self.last_check_y + 1).max(p.y);
        let end = top.min(start + BeaconBlockEntity::BLOCKS_CHECK_PER_TICK - 1);
        for y in start..=end {
            let (block, state) = world.get_block_and_state(&BlockPos::new(p.x, y, p.z));
            if let Some(color) = Self::beam_color(block) {
                self.add_color(color);
            } else if let Some(last) = self.checking.last_mut()
                && (state.opacity < 15 || block == &Block::BEDROCK)
            {
                last.height += 1;
            } else {
                self.checking.clear();
                return true;
            }
        }
        self.last_check_y = end;
        end >= top
    }

    fn finish(&mut self, world: &World) {
        std::mem::swap(&mut self.checking, &mut self.completed);
        self.checking.clear();
        self.last_check_y = world.get_bottom_y() - 1;
    }
}

pub struct BeaconBlockEntity {
    pub position: BlockPos,
    pub primary_effect: AtomicI32,
    pub secondary_effect: AtomicI32,
    pub levels: AtomicI32,
    dirty: AtomicBool,
    metadata: ContainerMetadata,
    beam: Mutex<BeamScan>,
}

impl BeaconBlockEntity {
    pub const ID: &'static str = "minecraft:beacon";
    const MAX_LEVELS: i32 = 4;
    const BLOCKS_CHECK_PER_TICK: i32 = 10;
    const BEACON_EFFECTS: [&'static [StatusEffect]; Self::MAX_LEVELS as usize] = [
        &[StatusEffect::SPEED, StatusEffect::HASTE],
        &[StatusEffect::RESISTANCE, StatusEffect::JUMP_BOOST],
        &[StatusEffect::STRENGTH],
        &[StatusEffect::REGENERATION],
    ];

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            primary_effect: AtomicI32::new(-1),
            secondary_effect: AtomicI32::new(-1),
            levels: AtomicI32::new(0),
            dirty: AtomicBool::new(false),
            metadata: ContainerMetadata::default(),
            beam: Mutex::new(BeamScan {
                last_check_y: position.0.y - 1,
                ..BeamScan::default()
            }),
        }
    }

    pub(crate) fn load_additional(&self, nbt: &NbtCompound) {
        let load = |name| {
            nbt.get_string(name)
                .and_then(|key| {
                    StatusEffect::from_minecraft_name(key).or_else(|| StatusEffect::from_name(key))
                })
                .map(|effect| i32::from(effect.id))
                .or_else(|| nbt.get_int(name))
                .filter(|&id| Self::required_levels(Some(id)) <= Self::MAX_LEVELS)
                .unwrap_or(-1)
        };
        self.primary_effect
            .store(load("primary_effect"), Ordering::Relaxed);
        self.secondary_effect
            .store(load("secondary_effect"), Ordering::Relaxed);
        self.replace_metadata(&ContainerMetadata::from_nbt(nbt));
    }

    fn replace_metadata(&self, metadata: &ContainerMetadata) {
        *self
            .metadata
            .custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = metadata.get_custom_name();
        *self
            .metadata
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = metadata.get_lock();
    }

    fn required_levels(id: Option<i32>) -> i32 {
        let Some(id) = id else { return 0 };
        Self::BEACON_EFFECTS
            .iter()
            .position(|tier| tier.iter().any(|e| i32::from(e.id) == id))
            .map_or(i32::MAX, |tier| tier as i32 + 1)
    }

    #[must_use]
    pub fn validate_effects(primary: Option<i32>, secondary: Option<i32>, levels: i32) -> bool {
        let first = Self::required_levels(primary);
        let second = Self::required_levels(secondary);
        first <= levels
            && first < Self::MAX_LEVELS
            && (secondary.is_none()
                || (levels >= Self::MAX_LEVELS
                    && (second == Self::MAX_LEVELS || primary == secondary)))
    }

    fn update_base(&self, world: &Arc<World>) -> Option<i32> {
        let pos = self.position.0;
        for level in 1..=Self::MAX_LEVELS {
            let y = pos.y - level;
            if y < world.get_bottom_y() {
                return Some(level - 1);
            }
            for x in pos.x - level..=pos.x + level {
                for z in pos.z - level..=pos.z + level {
                    let at = BlockPos::new(x, y, z);
                    let Some(id) = world.get_block_state_id_if_loaded(&at) else {
                        // An unloaded neighbour must not look like a missing pyramid block.
                        if let Some(server) = world.server.upgrade() {
                            let world = world.clone();
                            server.spawn_task(async move {
                                world.get_block_state_id_async(&at).await;
                            });
                        }
                        return None;
                    };
                    if !Block::from_state_id(id).has_tag(&tag::Block::MINECRAFT_BEACON_BASE_BLOCKS)
                    {
                        return Some(level - 1);
                    }
                }
            }
        }
        Some(Self::MAX_LEVELS)
    }

    fn beam(&self) -> MutexGuard<'_, BeamScan> {
        self.beam
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn beam_sections(&self) -> Vec<BeamSection> {
        if self.levels.load(Ordering::Relaxed) == 0 {
            Vec::new()
        } else {
            self.beam().completed.clone()
        }
    }

    fn play_sound(&self, world: &World, sound: Sound) {
        world.play_sound(
            sound,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
        );
    }

    fn apply_effects(&self, world: &World, levels: i32) {
        let Some(primary) =
            StatusEffect::from_id(self.primary_effect.load(Ordering::Relaxed) as u16)
        else {
            return;
        };
        let secondary = StatusEffect::from_id(self.secondary_effect.load(Ordering::Relaxed) as u16)
            .filter(|_| levels >= Self::MAX_LEVELS);
        let range = f64::from(levels * 10 + 10);
        let bounds = BoundingBox::from_block(&self.position)
            .expand_all(range)
            .expand_towards(0., f64::from(world.dimension.height), 0.);
        let players = world.get_players_at_box(&bounds);
        let apply = |effect_type: &'static StatusEffect, amplifier| {
            for player in &players {
                if !player.is_spectator() {
                    player.add_effect(Effect {
                        effect_type,
                        duration: (9 + levels * 2) * 20,
                        amplifier,
                        ambient: true,
                        show_particles: true,
                        show_icon: true,
                        blend: false,
                    });
                }
            }
        };
        apply(primary, u8::from(secondary == Some(primary)));
        if let Some(other) = secondary
            && other != primary
        {
            apply(other, 0);
        }
    }

    fn activate(&self, world: &World, levels: i32) {
        self.play_sound(world, Sound::BlockBeaconActivate);
        let p = self.position.0.to_f64();
        let bounds =
            BoundingBox::new_array([p.x, p.y - 4., p.z], [p.x, p.y, p.z]).expand(10., 5., 10.);
        for player in world.get_players_at_box(&bounds) {
            if !player.is_spectator() {
                player.trigger_advancement(AdvancementTrigger::ConstructBeacon { level: levels });
            }
        }
    }
}

impl PropertyDelegate for BeaconBlockEntity {
    fn get_property(&self, index: i32) -> i32 {
        // Menu data reserves zero for an absent effect. SetBeacon uses raw registry IDs.
        match index {
            0 => self.levels.load(Ordering::Relaxed),
            1 => self.primary_effect.load(Ordering::Relaxed) + 1,
            2 => self.secondary_effect.load(Ordering::Relaxed) + 1,
            _ => 0,
        }
    }

    fn set_property(&self, index: i32, value: i32) {
        let effect = match index {
            1 => &self.primary_effect,
            2 => &self.secondary_effect,
            _ => return,
        };
        let id = value
            .checked_sub(1)
            .filter(|&id| Self::required_levels(Some(id)) <= Self::MAX_LEVELS);
        effect.store(id.unwrap_or(-1), Ordering::Relaxed);
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn get_properties_size(&self) -> i32 {
        3
    }
}

impl BeaconAccess for BeaconBlockEntity {
    fn still_valid(&self, player: &dyn InventoryPlayer) -> bool {
        let Some(player) = player.as_any().downcast_ref::<Player>() else {
            return false;
        };
        self.still_valid_for(player)
    }

    fn select_effects(
        &self,
        player: &dyn InventoryPlayer,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) -> bool {
        let Some(player) = player.as_any().downcast_ref::<Player>() else {
            return false;
        };
        if !Self::validate_effects(primary, secondary, self.levels.load(Ordering::Relaxed)) {
            return false;
        }
        if !self.beam().completed.is_empty() {
            self.play_sound(&player.world(), Sound::BlockBeaconPowerSelect);
        }
        self.set_property(1, primary.map_or(0, |id| id + 1));
        self.set_property(2, secondary.map_or(0, |id| id + 1));
        true
    }
}

impl BlockEntity for BeaconBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        let beacon = Self::new(position);
        beacon.load_additional(nbt);
        beacon
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        for (key, value) in [
            ("primary_effect", &self.primary_effect),
            ("secondary_effect", &self.secondary_effect),
        ] {
            if let Some(effect) = StatusEffect::from_id(value.load(Ordering::Relaxed) as u16) {
                nbt.put_string(key, effect.minecraft_name.to_owned());
            }
        }
        nbt.put_int("Levels", self.levels.load(Ordering::Relaxed));
        self.metadata.write_nbt(nbt);
    }

    fn tick(&self, world: &Arc<World>) {
        let completed = self.beam().advance(world, self.position);
        let previous = self.levels.load(Ordering::Relaxed);
        let mut levels = previous;
        // The 80-tick update sees the previous scan, even on a completion tick.
        if world.get_world_age() % 80 == 0 && !self.beam().completed.is_empty() {
            levels = self.update_base(world).unwrap_or(previous);
            if previous != levels {
                self.levels.store(levels, Ordering::Relaxed);
                self.dirty.store(true, Ordering::Relaxed);
            }
            if levels > 0 {
                self.apply_effects(world, levels);
                self.play_sound(world, Sound::BlockBeaconAmbient);
            }
        }
        if completed {
            self.beam().finish(world);
            if previous == 0 && levels > 0 {
                self.activate(world, levels);
            } else if previous > 0 && levels == 0 {
                self.play_sound(world, Sound::BlockBeaconDeactivate);
            }
        }
    }

    fn set_removed(&self, world: &World) {
        self.play_sound(world, Sound::BlockBeaconDeactivate);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        // Implicit item components replace both fields, even after block_entity_data.
        let metadata = ContainerMetadata::default();
        metadata.apply_item_components(stack);
        self.replace_metadata(&metadata);
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_name_only(stack);
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_item_components(stack);
        if let Some(data) =
            stack.get_data_component_mut::<pumpkin_data::data_component_impl::BlockEntityDataImpl>()
        {
            data.nbt.child_tags.remove("CustomName");
            data.nbt.child_tags.remove("lock");
        }
    }

    fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        self.metadata.get_lock()
    }

    fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        self.metadata.get_custom_name()
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let name = self
            .get_custom_name()
            .map(pumpkin_util::text::TextComponent::get_text);
        Some(build_beacon_actor(
            self.position,
            self.get_property(1),
            self.get_property(2),
            name.as_deref(),
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Builds the Bedrock block-actor NBT for beacons.
#[must_use]
pub fn build_beacon_actor(
    position: BlockPos,
    primary: i32,
    secondary: i32,
    custom_name: Option<&str>,
) -> NbtCompound {
    super::bedrock::BedrockBlockActorBuilder::new("Beacon", position)
        .movable(false)
        .custom_name(custom_name)
        .put_int("primary", primary.max(0))
        .put_int("secondary", secondary.max(0))
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TestServer, TestWorld};

    #[test]
    fn beacon_actor_builder() {
        let pos = BlockPos::new(5, 64, 5);
        let nbt = build_beacon_actor(pos, 1, 1, None);
        assert_eq!(nbt.get_string("id"), Some("Beacon"));
        assert_eq!(nbt.get_int("primary"), Some(1));
        assert_eq!(nbt.get_int("secondary"), Some(1));
        assert_eq!(nbt.get_bool("isMovable"), Some(false));
    }

    #[test]
    fn beacon_placement_replaces_embedded_lock_and_name() {
        use pumpkin_data::{data_component_impl::LockImpl, item::Item};
        use pumpkin_nbt::{nbt_compound_tag, tag::NbtTag};

        let saved = nbt_compound_tag! {
            "CustomName": NbtTag::String("Old".into()),
            "lock": nbt_compound_tag! { "items": NbtTag::String("minecraft:emerald".into()) }
        };
        let beacon = BeaconBlockEntity::from_nbt(saved.extract_compound().unwrap(), BlockPos::ZERO);
        assert!(beacon.get_lock().is_some());
        assert!(beacon.get_custom_name().is_some());
        let mut stack = ItemStack::new(1, &Item::BEACON);
        beacon.apply_item_components(&stack);
        assert!(beacon.get_lock().is_none());
        assert!(beacon.get_custom_name().is_none());

        let lock = LockImpl::read_data(&nbt_compound_tag! {
            "predicates": nbt_compound_tag! { "minecraft:custom_data": NbtTag::String("{key:1b}".into()) }
        }).unwrap();
        stack.set_data_component(lock);
        beacon.apply_item_components(&stack);
        let lock = beacon.get_lock().unwrap();
        let mut key = ItemStack::new(1, &Item::STICK);
        assert!(!lock.unlocks_with(&key));
        let mut data = NbtCompound::new();
        data.put_byte("key", 1);
        key.set_data_component(pumpkin_data::data_component_impl::CustomDataImpl::new(data));
        assert!(lock.unlocks_with(&key));
    }

    #[test]
    fn beacon_nested_lock_matches_both_custom_data_encodings() {
        use crate::block::entities::can_unlock;
        use pumpkin_command::{snbt::SnbtParser, string_reader::StringReader};
        use pumpkin_data::{data_component_impl::BundleContentsImpl, item::Item};

        let parse =
            |text: &str| SnbtParser::parse_for_commands(&mut StringReader::new(text)).unwrap();
        let matches = |predicate: &str, key| {
            let saved = parse(predicate);
            let beacon =
                BeaconBlockEntity::from_nbt(saved.extract_compound().unwrap(), BlockPos::ZERO);
            can_unlock(&beacon.get_lock().unwrap(), key)
        };
        let key = |text: &str| {
            ItemStack::read_item_stack(parse(text).extract_compound().unwrap()).unwrap()
        };
        let exact = r#"{lock:{components:{"minecraft:lock":{predicates:{"minecraft:custom_data":"{key:1b}"}}}}}"#;
        assert!(matches(
            exact,
            key(
                r#"{id:"minecraft:beacon",components:{"minecraft:lock":{predicates:{"minecraft:custom_data":{key:1b}}}}}"#
            )
        ));
        assert!(!matches(
            exact,
            key(
                r#"{id:"minecraft:beacon",components:{"minecraft:lock":{predicates:{"minecraft:custom_data":"{key:0b}"}}}}"#
            )
        ));

        let mut bundle = ItemStack::new(1, &Item::BUNDLE);
        let bundled = r#"{id:"minecraft:beacon",components:{"minecraft:lock":{predicates:{"minecraft:custom_data":"{key:1b}"}}}}"#;
        bundle.set_data_component(BundleContentsImpl::new(vec![key(bundled)]));
        assert!(matches(
            &format!(r#"{{lock:{{components:{{"minecraft:bundle_contents":[{bundled}]}}}}}}"#),
            bundle.clone(),
        ));
        assert!(matches(
            r#"{lock:{predicates:{"minecraft:bundle_contents":{items:{contains:[{components:{"minecraft:lock":{predicates:{"minecraft:custom_data":"{key:1b}"}}}}]}}}}}"#,
            bundle,
        ));
    }

    #[test]
    fn beacon_load_filters_effects_and_recomputes_levels() {
        let mut tag = NbtCompound::new();
        tag.put_int("Levels", 4);
        tag.put_int("primary_effect", i32::from(StatusEffect::SPEED.id));
        tag.put_string("secondary_effect", "minecraft:poison".into());
        let beacon = BeaconBlockEntity::from_nbt(&tag, BlockPos::ZERO);
        assert_eq!(beacon.get_property(0), 0);
        assert_eq!(beacon.get_property(1), 1);
        assert_eq!(beacon.get_property(2), 0);
        let saved = beacon.chunk_data_nbt().unwrap_or_default();
        assert_eq!(saved.get_string("primary_effect"), Some("minecraft:speed"));
        assert!(saved.get("secondary_effect").is_none());
    }

    #[tokio::test]
    async fn beacon_uses_last_completed_scan_before_checking_the_base()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let world = TestWorld::new();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let place = |at: BlockPos, block: &Block| {
            world.set_block_state(&at, block.default_state.id, BlockFlags::NOTIFY_ALL);
        };
        place(pos, &Block::BEACON);
        for x in 7..=9 {
            for z in 7..=9 {
                place(BlockPos::new(x, 63, z), &Block::IRON_BLOCK);
            }
        }
        place(pos.up(), &Block::BEDROCK);
        place(BlockPos::new(8, 66, 8), &Block::RED_STAINED_GLASS_PANE);
        let top = BlockPos::new(8, 74, 8);
        place(top, &Block::TINTED_GLASS);
        let beacon = BeaconBlockEntity::new(pos);
        let tick = |age| {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = age;
            beacon.tick(&world);
            beacon.get_property(0)
        };
        assert_eq!(tick(78), 0);
        assert_eq!(tick(79), 0);
        place(top, &Block::BLUE_STAINED_GLASS);
        assert_eq!(tick(80), 0);
        assert_eq!(tick(81), 0);
        assert_eq!(tick(82), 0);
        assert_eq!(tick(160), 1);
        let sections = beacon.beam_sections();
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].height, 2);
        assert_eq!(sections[1].height, 8);
        assert_eq!(sections[2].color, 0xff76_3968);
        place(pos.up(), &Block::STONE);
        tick(161);
        place(BlockPos::new(7, 63, 7), &Block::AIR);
        assert_eq!(tick(240), 1);
        place(pos.up(), &Block::AIR);
        tick(241);
        assert_eq!(tick(320), 1);
        assert_eq!(tick(400), 0);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn beacon_payment_refund_respects_item_spawn_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            entity::ai::test_support,
            plugin::{
                BoxFuture, EventRwHandler,
                api::events::{EventPriority, entity::item_spawn::ItemSpawnEvent},
            },
            server::Server,
        };
        use pumpkin_data::{dimension::Dimension, item::Item};
        use pumpkin_inventory::{
            Clearable, beacon_screen_handler::create_beacon_handler, screen_handler::ScreenHandler,
        };

        struct CancelRefund(AtomicI32, std::sync::Weak<Player>);
        impl EventRwHandler<ItemSpawnEvent> for CancelRefund {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut ItemSpawnEvent,
            ) -> BoxFuture<'a, ()> {
                if event.item_name == Item::EMERALD.registry_key {
                    if let Some(player) = self.1.upgrade() {
                        player.close_handled_screen();
                    }
                    self.0.store(event.entity_id, Ordering::Relaxed);
                    event.cancelled = true;
                }
                Box::pin(std::future::ready(()))
            }
        }

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Refund")?;
        let listener = Arc::new(CancelRefund(AtomicI32::new(-1), Arc::downgrade(&player)));
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        let beacon = Arc::new(BeaconBlockEntity::new(BlockPos::new(8, 64, 8)));
        let close_with_payment = || {
            let menu = create_beacon_handler(1, player.inventory(), beacon.clone());
            menu.get_behaviour().slots[0].set_stack(ItemStack::new(1, &Item::EMERALD));
            *player.current_screen_handler.lock().unwrap() = Arc::new(std::sync::Mutex::new(menu));
            player.on_handled_screen_closed();
        };
        close_with_payment();
        assert_eq!(player.inventory().count_item(&Item::EMERALD), 1);
        let id = listener.0.load(Ordering::Relaxed);
        assert_ne!(id, -1);
        assert!(world.get_entity_by_id(id).is_none());

        player.living_entity.set_health(0.0);
        player.inventory().clear();
        close_with_payment();
        assert_eq!(player.inventory().count_item(&Item::EMERALD), 0);
        for _ in 0..20 {
            player.tick(&server);
        }
        assert_eq!(player.inventory().count_item(&Item::EMERALD), 0);

        player.inventory().clear();
        player.living_entity.reset_state();
        for _ in 0..40 {
            player.tick(&server);
        }
        assert_eq!(player.inventory().count_item(&Item::EMERALD), 1);
        Ok(())
    }

    async fn save_and_unload_pyramid_chunk(
        world: &World,
        pos: pumpkin_world::chunk_system::ChunkPos,
    ) {
        use pumpkin_world::chunk::io::{Dirtiable, FileIO};

        let (_, chunk) = world.level.loaded_chunks.remove(&pos).unwrap();
        chunk.light_populated.store(true, Ordering::Relaxed);
        chunk.mark_dirty(true);
        world.level.write_chunks(vec![(pos, chunk)]).await;
        world.level.chunk_saver.flush_all().await;
        assert!(world.level.is_chunk_generated(pos).await);
        assert!(!world.level.is_chunk_loaded(&pos));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn beacon_activation_and_effects_have_distinct_ranges()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{EntityBase, ai::test_support};
        use pumpkin_data::{Advancement, dimension::Dimension};
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Beacon")?;
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_player(&player);
        let pos = BlockPos::new(12, 64, 8);
        player.get_entity().set_pos(pos.to_centered_f64());
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let east = pos.offset(Vector3::new(4, 0, 0)).chunk_position();
        world
            .level
            .loaded_chunks
            .insert(east, ChunkData::empty_sync(1, 0));
        world.set_block_state(&pos, Block::BEACON.default_state.id, BlockFlags::NOTIFY_ALL);
        let entity = world.get_block_entity(&pos).ok_or("beacon missing")?;
        let beacon = entity
            .as_any()
            .downcast_ref::<BeaconBlockEntity>()
            .ok_or("wrong block entity")?;
        for (layer, block) in [
            (1, &Block::IRON_BLOCK),
            (2, &Block::GOLD_BLOCK),
            (3, &Block::EMERALD_BLOCK),
            (4, &Block::DIAMOND_BLOCK),
        ] {
            for x in pos.0.x - layer..=pos.0.x + layer {
                for z in pos.0.z - layer..=pos.0.z + layer {
                    world.set_block_state(
                        &BlockPos::new(x, 64 - layer, z),
                        block.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
            assert_eq!(beacon.update_base(&world), Some(layer));
        }
        let tick = |age| {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = age;
            beacon.tick(&world);
        };
        tick(80);
        tick(160);
        assert!(player.has_advancement(Advancement::NETHER_CREATE_FULL_BEACON));
        assert!(!player.has_effect(&StatusEffect::SPEED));

        let speed = Some(i32::from(StatusEffect::SPEED.id));
        assert!(beacon.select_effects(player.as_ref(), speed, speed));
        // The fourth layer extends east. Let the beacon reload it without generating terrain.
        save_and_unload_pyramid_chunk(&world, east).await;
        tick(240);
        assert_eq!(
            player.get_effect(&StatusEffect::SPEED).map(|e| e.amplifier),
            Some(1)
        );
        player.remove_effect(&StatusEffect::SPEED);

        for (level, radius, duration) in
            [(1, 20., 220), (2, 30., 260), (3, 40., 300), (4, 50., 340)]
        {
            player
                .get_entity()
                .set_pos(Vector3::new(f64::from(pos.0.x) + 1.4 + radius, 200., 8.5));
            beacon.apply_effects(&world, level);
            assert!(!player.has_effect(&StatusEffect::SPEED));
            player
                .get_entity()
                .set_pos(Vector3::new(f64::from(pos.0.x) + 1.2 + radius, 200., 8.5));
            beacon.apply_effects(&world, level);
            let effect = player
                .get_effect(&StatusEffect::SPEED)
                .ok_or("missing Speed at beacon edge")?;
            assert_eq!(effect.duration, duration);
            assert_eq!(effect.amplifier, u8::from(level == 4));
            player.remove_effect(&StatusEffect::SPEED);
        }
        assert!(beacon.select_effects(
            player.as_ref(),
            speed,
            Some(i32::from(StatusEffect::REGENERATION.id))
        ));
        beacon.apply_effects(&world, 4);
        assert!(player.has_effect(&StatusEffect::REGENERATION));
        Ok(())
    }
}
