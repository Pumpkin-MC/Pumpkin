use pumpkin_data::data_component_impl::IDSetContent;
use pumpkin_data::tag::Taggable;
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use pumpkin_data::effect::StatusEffect;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;

use crate::block::entities::BlockEntity;
use crate::world::World;
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_world::chunk::ChunkHeightmapType;

/// One vertical segment of the beacon beam, matching vanilla `BeaconBeamOwner.Section`.
#[derive(Clone, Debug, PartialEq)]
pub struct BeamSection {
    pub color: [f32; 3],
    pub height: i32,
}

impl BeamSection {
    #[must_use]
    pub const fn new(color: [f32; 3]) -> Self {
        Self { color, height: 0 }
    }
}

pub struct BeaconBlockEntity {
    pub position: BlockPos,
    pub primary_effect: AtomicI32,
    pub secondary_effect: AtomicI32,
    pub levels: AtomicI32,
    pub dirty: AtomicBool,
    pub payment: Arc<Mutex<ItemStack>>,

    // Vanilla Parity Fields
    pub custom_name: Mutex<Option<String>>,
    pub lock_key: Mutex<Option<String>>,
    pub metadata: super::ContainerMetadata,
    pub last_check_y: AtomicI32,
    pub beam_sections: Mutex<Vec<BeamSection>>,
    pub checking_beam_sections: Mutex<Vec<BeamSection>>,
}

impl BeaconBlockEntity {
    pub const ID: &'static str = "minecraft:beacon";

    // ContainerData Property Constants
    pub const DATA_LEVELS: usize = 0;
    pub const DATA_PRIMARY: usize = 1;
    pub const DATA_SECONDARY: usize = 2;
    pub const NUM_DATA_VALUES: usize = 3;

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            primary_effect: AtomicI32::new(-1),
            secondary_effect: AtomicI32::new(-1),
            levels: AtomicI32::new(0),
            dirty: AtomicBool::new(false),
            payment: Arc::new(Mutex::new(ItemStack::EMPTY.clone())),
            custom_name: Mutex::new(None),
            lock_key: Mutex::new(None),
            metadata: super::ContainerMetadata::default(),
            last_check_y: AtomicI32::new(position.0.y - 1),
            beam_sections: Mutex::new(Vec::new()),
            checking_beam_sections: Mutex::new(Vec::new()),
        }
    }

    /// Replicates the Java `ContainerData` used to sync values to the `BeaconMenu`
    pub fn get_data(&self, id: usize) -> i32 {
        match id {
            Self::DATA_LEVELS => self.levels.load(Ordering::Relaxed),
            Self::DATA_PRIMARY => self.primary_effect.load(Ordering::Relaxed),
            Self::DATA_SECONDARY => self.secondary_effect.load(Ordering::Relaxed),
            _ => 0,
        }
    }

    pub fn set_data(&self, id: usize, value: i32) {
        match id {
            Self::DATA_LEVELS => self.levels.store(value, Ordering::Relaxed),
            Self::DATA_PRIMARY => self.primary_effect.store(value, Ordering::Relaxed),
            Self::DATA_SECONDARY => self.secondary_effect.store(value, Ordering::Relaxed),
            _ => {}
        }
        self.mark_dirty();
    }

    #[must_use]
    pub const fn is_valid_primary_effect(effect_id: i32, levels: i32) -> bool {
        match effect_id {
            // Speed (1), Haste (3)
            1 | 3 => levels >= 1,
            // Resistance (11), Jump Boost (8)
            11 | 8 => levels >= 2,
            // Strength (5)
            5 => levels >= 3,
            _ => false,
        }
    }

    #[must_use]
    pub const fn is_valid_secondary_effect(
        primary_id: i32,
        secondary_id: i32,
        levels: i32,
    ) -> bool {
        if secondary_id <= 0 {
            return true;
        }
        if levels < 4 {
            return false;
        }
        // Regeneration (10) or identical to primary
        secondary_id == 10 || secondary_id == primary_id
    }

    #[must_use]
    pub fn validate_effects(primary: Option<i32>, secondary: Option<i32>, levels: i32) -> bool {
        let primary_id = primary.unwrap_or(0);
        let secondary_id = secondary.unwrap_or(0);

        if primary_id > 0 && !Self::is_valid_primary_effect(primary_id, levels) {
            return false;
        }

        if secondary_id > 0 && !Self::is_valid_secondary_effect(primary_id, secondary_id, levels) {
            return false;
        }

        true
    }

    pub fn update_base(&self, world: &Arc<World>) -> i32 {
        let x = self.position.0.x;
        let y = self.position.0.y;
        let z = self.position.0.z;

        let mut current_level = 0;

        for level in 1..=4 {
            let layer_y = y - level;
            if layer_y < world.dimension.min_y {
                break;
            }

            let mut layer_valid = true;
            for dx in -level..=level {
                for dz in -level..=level {
                    let block_pos = BlockPos::new(x + dx, layer_y, z + dz);
                    let state = world.get_block_state(&block_pos);
                    let block = world.get_block(&block_pos);

                    if !block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_BEACON_BASE_BLOCKS) {
                        layer_valid = false;
                        break;
                    }

                    // Optional: Stricter block type validations can happen here
                    let _ = state;
                }
                if !layer_valid {
                    break;
                }
            }

            if layer_valid {
                current_level = level;
            } else {
                break;
            }
        }

        current_level
    }

    /// Vanilla `BlockState.getBeaconColorMultiplier`: the beacon itself is white and
    /// stained glass (panes) tint the beam with their dye color.
    fn beam_color(state: &pumpkin_data::BlockState) -> Option<[f32; 3]> {
        let block = state.id.to_block();
        let name = block.name;
        if name == "beacon" {
            return Some([1.0, 1.0, 1.0]);
        }
        let color_name = name
            .strip_suffix("_stained_glass")
            .or_else(|| name.strip_suffix("_stained_glass_pane"))?;
        let color = pumpkin_data::dye_color::DyeColor::by_name(color_name)?;
        let rgb = color.texture_diffuse_color();
        Some([
            ((rgb >> 16) & 0xff) as f32 / 255.0,
            ((rgb >> 8) & 0xff) as f32 / 255.0,
            (rgb & 0xff) as f32 / 255.0,
        ])
    }

    /// Port of vanilla `BeaconBlockEntity.tick` beam-section scan: walks up to 10 blocks per
    /// tick towards the world surface, splitting the beam on tinted glass and stopping at
    /// blocks that block light (bedrock excluded). `beam_sections` stays empty while the
    /// path to the sky is obstructed.
    pub fn update_beam(&self, world: &Arc<World>) {
        let pos = self.position;
        let x = pos.0.x;
        let y = pos.0.y;
        let z = pos.0.z;
        let surface_height = world.get_heightmap_height(ChunkHeightmapType::WorldSurface, x, z) + 1;
        let mut last_check_y = self.last_check_y.load(Ordering::Relaxed);
        let mut check_y;

        let mut sections = self
            .checking_beam_sections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last_check_y < y {
            sections.clear();
            last_check_y = y - 1;
            check_y = y;
        } else {
            check_y = last_check_y + 1;
        }

        let mut processed = 0;
        while processed < 10 && check_y <= surface_height {
            let block_pos = BlockPos::new(x, check_y, z);
            let state = world.get_block_state(&block_pos);
            if let Some(color) = Self::beam_color(state) {
                if sections.len() <= 1 {
                    sections.push(BeamSection::new(color));
                } else if let Some(last) = sections.last_mut() {
                    if last.color == color {
                        last.height += 1;
                    } else {
                        let mixed = [
                            f32::midpoint(last.color[0], color[0]),
                            f32::midpoint(last.color[1], color[1]),
                            f32::midpoint(last.color[2], color[2]),
                        ];
                        sections.push(BeamSection::new(mixed));
                    }
                }
            } else {
                let obstructed =
                    state.opacity >= 15 && state.id.to_block() != &pumpkin_data::Block::BEDROCK;
                if sections.is_empty() || obstructed {
                    sections.clear();
                    last_check_y = surface_height;
                    break;
                }
                if let Some(last) = sections.last_mut() {
                    last.height += 1;
                }
            }
            check_y += 1;
            last_check_y += 1;
            processed += 1;
        }

        if last_check_y >= surface_height {
            self.last_check_y
                .store(world.get_bottom_y() - 1, Ordering::Relaxed);
            let mut beam_sections = self
                .beam_sections
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *beam_sections = std::mem::take(&mut *sections);
        } else {
            self.last_check_y.store(last_check_y, Ordering::Relaxed);
        }
    }

    /// Rechecks the whole column above the beacon so effect ticks never trust a
    /// multi-tick beam scan that a world edit may have invalidated.
    fn is_beam_unobstructed(&self, world: &World) -> bool {
        let pos = self.position;
        let x = pos.0.x;
        let z = pos.0.z;
        let surface_height = world.get_heightmap_height(ChunkHeightmapType::WorldSurface, x, z) + 1;
        for y in (pos.0.y + 1)..=surface_height {
            let state = world.get_block_state(&BlockPos::new(x, y, z));
            if Self::beam_color(state).is_none()
                && state.opacity >= 15
                && state.id.to_block() != &pumpkin_data::Block::BEDROCK
            {
                return false;
            }
        }
        true
    }

    fn trigger_construct_beacon(&self, world: &Arc<World>, levels: i32) {
        if self.primary_effect.load(Ordering::Relaxed) <= 0 {
            return;
        }
        let range = f64::from(levels * 10 + 10);
        let pos = self.position.0.to_f64();
        let bounds = BoundingBox::new_array(
            [pos.x - range, pos.y - range, pos.z - range],
            [
                pos.x + range + 1.0,
                pos.y + range + 1.0 + 384.0,
                pos.z + range + 1.0,
            ],
        );
        let players = world.players.load();
        for player in players.iter() {
            if bounds.intersects(&player.living_entity.entity.bounding_box.load()) {
                player.trigger_advancement(
                    crate::entity::player::advancement::trigger::AdvancementTrigger::ConstructBeacon {
                        level: levels,
                    },
                );
            }
        }
    }

    pub fn apply_effects(&self, world: &Arc<World>, levels: i32) {
        let primary_id = self.primary_effect.load(Ordering::Relaxed);
        let secondary_id = self.secondary_effect.load(Ordering::Relaxed);

        if primary_id <= 0 {
            return;
        }

        let primary_effect = StatusEffect::from_id(primary_id as u16);
        let secondary_effect = StatusEffect::from_id(secondary_id as u16);

        // Vanilla duration: (9 + levels * 2) * 20 ticks
        let duration_ticks = (9 + levels * 2) * 20;

        // Base amplifier: primary gets amp 1 (Level II) if secondary matches primary
        let base_amp = i32::from(levels >= 4 && primary_id == secondary_id);

        // Vanilla Range is level * 10 + 10 blocks in each horizontal direction
        let range = f64::from(levels * 10 + 10);
        let pos = self.position.0.to_f64();
        let box_min = [pos.x - range, pos.y - range, pos.z - range];
        let box_max = [
            pos.x + range + 1.0,
            pos.y + range + 1.0 + 384.0,
            pos.z + range + 1.0,
        ];
        let bounds = BoundingBox::new_array(box_min, box_max);

        // Apply effect to all players in range
        let players = world.players.load();
        for player in players.iter() {
            if !bounds.intersects(&player.living_entity.entity.bounding_box.load()) {
                continue;
            }

            if let Some(effect) = primary_effect {
                player.add_effect(pumpkin_data::potion::Effect {
                    effect_type: effect,
                    duration: duration_ticks,
                    amplifier: base_amp as u8,
                    ambient: true,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                });
            }

            if levels >= 4
                && primary_id != secondary_id
                && let Some(effect) = secondary_effect
            {
                player.add_effect(pumpkin_data::potion::Effect {
                    effect_type: effect,
                    duration: duration_ticks,
                    amplifier: 0,
                    ambient: true,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                });
            }
        }
    }
}

impl BlockEntity for BeaconBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let primary = nbt
            .get_string("primary_effect")
            .and_then(|s| {
                StatusEffect::from_minecraft_name(s)
                    .or_else(|| StatusEffect::from_name(s))
                    .map(|e| e.id as i32)
            })
            .or_else(|| nbt.get_int("primary_effect"))
            .unwrap_or(-1);
        let secondary = nbt
            .get_string("secondary_effect")
            .and_then(|s| {
                StatusEffect::from_minecraft_name(s)
                    .or_else(|| StatusEffect::from_name(s))
                    .map(|e| e.id as i32)
            })
            .or_else(|| nbt.get_int("secondary_effect"))
            .unwrap_or(-1);
        let levels = nbt.get_int("Levels").unwrap_or(0);
        let custom_name = nbt
            .get_string("CustomName")
            .or_else(|| nbt.get_string("custom_name"))
            .map(std::string::ToString::to_string);
        let lock_key = nbt.get_string("Lock").map(std::string::ToString::to_string);

        Self {
            position,
            primary_effect: AtomicI32::new(primary),
            secondary_effect: AtomicI32::new(secondary),
            levels: AtomicI32::new(levels),
            dirty: AtomicBool::new(false),
            payment: Arc::new(Mutex::new(ItemStack::EMPTY.clone())),
            custom_name: Mutex::new(custom_name),
            lock_key: Mutex::new(lock_key),
            metadata: super::ContainerMetadata::from_nbt(nbt),
            last_check_y: AtomicI32::new(position.0.y - 1),
            beam_sections: Mutex::new(Vec::new()),
            checking_beam_sections: Mutex::new(Vec::new()),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let primary = self.primary_effect.load(Ordering::Relaxed);
        if primary >= 0 {
            if let Some(eff) = <StatusEffect as IDSetContent>::from_id(primary as u16) {
                nbt.put_string("primary_effect", eff.minecraft_name.to_string());
            } else {
                nbt.put_int("primary_effect", primary);
            }
        }
        let secondary = self.secondary_effect.load(Ordering::Relaxed);
        if secondary >= 0 {
            if let Some(eff) = <StatusEffect as IDSetContent>::from_id(secondary as u16) {
                nbt.put_string("secondary_effect", eff.minecraft_name.to_string());
            } else {
                nbt.put_int("secondary_effect", secondary);
            }
        }
        nbt.put_int("Levels", self.levels.load(Ordering::Relaxed));

        if let Some(name) = &*self
            .custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            nbt.put_string("CustomName", name.clone());
        }
        if let Some(lock) = &*self
            .lock_key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            nbt.put_string("Lock", lock.clone());
        }
        self.metadata.write_nbt(nbt);
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        self.metadata.apply_item_components(stack);
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_name_only(stack);
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_item_components(stack);
    }

    fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        self.metadata.get_lock()
    }

    fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        self.metadata.get_custom_name()
    }

    fn tick(&self, world: &Arc<World>) {
        self.update_beam(world);

        // Check properties every 80 ticks matching Java
        if world.get_time_of_day() % 80 == 0 {
            let levels = self.update_base(world);
            self.levels.store(levels, Ordering::Relaxed);

            if levels > 0 {
                self.trigger_construct_beacon(world, levels);
                if self.is_beam_unobstructed(world) {
                    self.apply_effects(world, levels);
                }
            }
        }
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        let primary = self.primary_effect.load(Ordering::Relaxed);
        if primary >= 0 {
            if let Some(eff) = <StatusEffect as IDSetContent>::from_id(primary as u16) {
                nbt.put_string("primary_effect", eff.minecraft_name.to_string());
            } else {
                nbt.put_int("primary_effect", primary);
            }
        }
        let secondary = self.secondary_effect.load(Ordering::Relaxed);
        if secondary >= 0 {
            if let Some(eff) = <StatusEffect as IDSetContent>::from_id(secondary as u16) {
                nbt.put_string("secondary_effect", eff.minecraft_name.to_string());
            } else {
                nbt.put_int("secondary_effect", secondary);
            }
        }
        nbt.put_int("Levels", self.levels.load(Ordering::Relaxed));
        if let Ok(name) = self.custom_name.try_lock()
            && let Some(ref name) = *name
        {
            nbt.put_string("CustomName", name.clone());
        }
        if let Ok(lock) = self.lock_key.try_lock()
            && let Some(ref lock) = *lock
        {
            nbt.put_string("Lock", lock.clone());
        }
        Some(nbt)
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let name_guard = self.custom_name.lock().ok();
        let name = name_guard.as_ref().and_then(|n| n.as_deref());
        Some(build_beacon_actor(
            self.position,
            self.primary_effect.load(Ordering::Relaxed),
            self.secondary_effect.load(Ordering::Relaxed),
            name,
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl Inventory for BeaconBlockEntity {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        self.payment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.payment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            let mut removed = ItemStack::EMPTY.clone();
            let mut guard = self
                .payment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::swap(&mut removed, &mut *guard);
            self.mark_dirty();
            removed
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        if slot == 0 {
            let mut stack = self
                .payment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stack.is_empty() {
                return ItemStack::EMPTY.clone();
            }
            let res = stack.split(amount);
            self.mark_dirty();
            res
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if slot == 0 {
            *self
                .payment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
            self.mark_dirty();
        }
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for BeaconBlockEntity {
    fn clear(&self) {
        if let Ok(mut payment) = self.payment.try_lock() {
            *payment = ItemStack::EMPTY.clone();
        }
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

    #[test]
    fn beacon_actor_builder() {
        let pos = BlockPos::new(5, 64, 5);
        let nbt = build_beacon_actor(pos, 1, 1, None);
        assert_eq!(nbt.get_string("id"), Some("Beacon"));
        assert_eq!(nbt.get_int("primary"), Some(1));
        assert_eq!(nbt.get_int("secondary"), Some(1));
        assert_eq!(nbt.get_bool("isMovable"), Some(false));
    }
}
