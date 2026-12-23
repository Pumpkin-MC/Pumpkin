use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::block::blocks::redstone::is_diode;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase, living::LivingEntity};
use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::server::Server;
use crate::world::game_event::GameEventContext;
use crate::world::{World, map::MapData};
use crossbeam::atomic::AtomicCell;
use pumpkin_data::BlockDirection;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::MapIdImpl;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CMapItemData, CSetEntityMetadata, MapPatch, Metadata};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

struct DisplayedItem {
    stack: ItemStack,
    // Map saves key frames by position. Entity IDs can be reused after a restart.
    map_pos: Option<[i32; 3]>,
}

/// An item frame or glow item frame.
///
/// Holds the displayed item and its rotation so that comparators can read the
/// frame's analog output and so frames from vanilla worlds keep their data
/// across save cycles.
pub struct ItemFrameEntity {
    pub(crate) last_damage: std::sync::OnceLock<super::LastDamage>,
    entity: Entity,
    item_stack: Mutex<DisplayedItem>,
    /// Rotation of the displayed item, always in `0..8`.
    rotation: AtomicU8,
    /// The direction the frame faces, i.e. the axis pointing away from the
    /// block it hangs on. Stored as the vanilla 3D direction index
    /// (0 = down, 1 = up, 2 = north, 3 = south, 4 = west, 5 = east).
    facing: AtomicU8,
    item_drop_chance: AtomicCell<f32>,
    invisible: AtomicBool,
    fixed: AtomicBool,
    ticks_since_last_check: AtomicU8,
}

impl ItemFrameEntity {
    /// Facing used when a frame is created without NBT, matching vanilla.
    const DEFAULT_FACING: BlockDirection = BlockDirection::South;

    pub fn new(entity: Entity) -> Self {
        let facing = Self::DEFAULT_FACING.to_index();
        // The spawn packet reads the direction from the entity data field, so
        // it has to agree with `facing` or the frame spawns facing elsewhere.
        entity.data.store(i32::from(facing), Ordering::Relaxed);
        Self {
            last_damage: std::sync::OnceLock::new(),
            entity,
            item_stack: Mutex::new(DisplayedItem {
                stack: ItemStack::EMPTY.clone(),
                map_pos: None,
            }),
            rotation: AtomicU8::new(0),
            facing: AtomicU8::new(facing),
            item_drop_chance: AtomicCell::new(1.0),
            invisible: AtomicBool::new(false),
            fixed: AtomicBool::new(false),
            ticks_since_last_check: AtomicU8::new(0),
        }
    }

    /// Vanilla `ItemFrame.createBoundingBox`: a framed map covers the whole block face.
    fn frame_box(&self, has_framed_map: bool) -> BoundingBox {
        let size = if has_framed_map { 1.0 } else { 0.75 };
        super::hanging_bounding_box(self.entity.pos.load(), self.get_facing(), size, size)
    }

    pub(super) fn bounding_box(&self) -> BoundingBox {
        let has_framed_map = self.get_item().get_data_component::<MapIdImpl>().is_some();
        self.frame_box(has_framed_map)
    }

    /// Vanilla `ItemFrame.survives`. `None` while a block it needs is in an unloaded chunk.
    pub(crate) fn survives(&self) -> Option<bool> {
        if self.is_fixed() {
            return Some(true);
        }
        let world = self.entity.world.load();
        let facing = self.get_facing();
        let pop_box = self.frame_box(false);
        // Covers the supporting block and the block collision scan's one-block margin.
        if !super::chunks_loaded_under(&world, &pop_box.expand_all(1.0)) {
            return None;
        }
        if !world.no_block_collision(pop_box) {
            return Some(false);
        }
        let support = super::hanging_block(self.entity.pos.load(), facing, 1, 1)
            .offset(facing.opposite().to_offset());
        let (block, state) = world.get_block_and_state(&support);
        Some(
            (state.is_solid() || (facing.is_horizontal() && is_diode(block)))
                && super::hanging_can_coexist(&self.entity, facing, &pop_box, true),
        )
    }

    pub const fn is_glow(&self) -> bool {
        self.entity.entity_type.id == EntityType::GLOW_ITEM_FRAME.id
    }

    pub const fn get_add_item_sound(&self) -> Sound {
        if self.is_glow() {
            Sound::EntityGlowItemFrameAddItem
        } else {
            Sound::EntityItemFrameAddItem
        }
    }

    pub const fn get_remove_item_sound(&self) -> Sound {
        if self.is_glow() {
            Sound::EntityGlowItemFrameRemoveItem
        } else {
            Sound::EntityItemFrameRemoveItem
        }
    }

    pub const fn get_rotate_item_sound(&self) -> Sound {
        if self.is_glow() {
            Sound::EntityGlowItemFrameRotateItem
        } else {
            Sound::EntityItemFrameRotateItem
        }
    }

    pub const fn get_break_sound(&self) -> Sound {
        if self.is_glow() {
            Sound::EntityGlowItemFrameBreak
        } else {
            Sound::EntityItemFrameBreak
        }
    }

    pub const fn get_place_sound(&self) -> Sound {
        if self.is_glow() {
            Sound::EntityGlowItemFramePlace
        } else {
            Sound::EntityItemFramePlace
        }
    }

    pub fn get_facing(&self) -> BlockDirection {
        BlockDirection::from_index(self.facing.load(Ordering::Relaxed))
            .unwrap_or(Self::DEFAULT_FACING)
    }

    pub fn set_facing(&self, facing: BlockDirection) {
        let index = facing.to_index();
        self.facing.store(index, Ordering::Relaxed);
        self.entity.data.store(i32::from(index), Ordering::Relaxed);
    }

    fn displayed_item(&self) -> std::sync::MutexGuard<'_, DisplayedItem> {
        self.item_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get_item(&self) -> ItemStack {
        self.displayed_item().stack.clone()
    }

    fn frame_pos(&self) -> [i32; 3] {
        let pos = self.entity.block_pos.load().0;
        [pos.x, pos.y, pos.z]
    }

    fn remove_framed_map(&self, item: &mut DisplayedItem) {
        if let Some(pos) = item.map_pos.take()
            && let Some(id) = item.stack.get_data_component::<MapIdImpl>()
            && let Some(server) = self.entity.world.load().server.upgrade()
            && let Some(map) = server.map_manager.get_map(id.id)
        {
            map.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove_frame(pos);
        }
    }

    fn replace_item(&self, stack: ItemStack) -> ItemStack {
        let mut item = self.displayed_item();
        if !item.stack.are_equal(&stack) || item.map_pos.is_some_and(|pos| pos != self.frame_pos())
        {
            self.remove_framed_map(&mut item);
            if stack.item.has_tag(&tag::Item::MINECRAFT_CLONABLE_MAPS)
                && stack.get_data_component::<MapIdImpl>().is_some()
            {
                item.map_pos = Some(self.frame_pos());
            }
        }
        std::mem::replace(&mut item.stack, stack)
    }

    pub fn set_item(&self, mut item_stack: ItemStack, update_neighbours: bool) {
        if !item_stack.is_empty() {
            item_stack.item_count = 1;
        }

        let play_sound = !item_stack.is_empty();
        let item_serializer = ItemStackSerializer::from(item_stack.clone());
        self.replace_item(item_stack);

        self.entity.set_synced_data(
            pumpkin_data::tracked_data::item_frame::ITEM,
            item_serializer,
        );

        if play_sound {
            self.entity.play_sound(self.get_add_item_sound());
        }

        if update_neighbours {
            let world = self.entity.world.load();
            let pos = self.entity.block_pos.load();
            world.update_neighbors(&pos, None);
        }
    }

    pub fn get_rotation(&self) -> u8 {
        self.rotation.load(Ordering::Relaxed) % 8
    }

    pub fn set_rotation(&self, rotation: u8, update_neighbours: bool) {
        let rot = rotation % 8;
        self.rotation.store(rot, Ordering::Relaxed);

        self.entity
            .set_synced_data(pumpkin_data::tracked_data::item_frame::ROTATION, rot as i32);

        if update_neighbours {
            let world = self.entity.world.load();
            let pos = self.entity.block_pos.load();
            world.update_neighbors(&pos, None);
        }
    }

    pub fn get_drop_chance(&self) -> f32 {
        self.item_drop_chance.load()
    }

    pub fn set_drop_chance(&self, chance: f32) {
        self.item_drop_chance.store(chance);
    }

    pub fn is_fixed(&self) -> bool {
        self.fixed.load(Ordering::Relaxed)
    }

    pub fn set_fixed(&self, fixed: bool) {
        self.fixed.store(fixed, Ordering::Relaxed);
    }

    pub fn is_invisible(&self) -> bool {
        self.invisible.load(Ordering::Relaxed)
    }

    pub fn set_invisible(&self, invisible: bool) {
        self.invisible.store(invisible, Ordering::Relaxed);
    }

    pub fn get_frame_item_stack(&self) -> ItemStack {
        if self.is_glow() {
            ItemStack::new(1, &Item::GLOW_ITEM_FRAME)
        } else {
            ItemStack::new(1, &Item::ITEM_FRAME)
        }
    }

    pub fn get_frame_item_stack_with_data(&self) -> ItemStack {
        let mut stack = self.get_frame_item_stack();
        if let Some(custom_name) = self.entity.custom_name.load().as_ref().clone() {
            stack.set_custom_name(custom_name.to_pretty_console());
        }
        stack
    }

    pub fn get_pick_result(&self) -> ItemStack {
        let framed_stack = self.get_item();
        if framed_stack.is_empty() {
            self.get_frame_item_stack_with_data()
        } else {
            framed_stack
        }
    }

    /// The comparator signal this frame produces.
    ///
    /// Vanilla: `getItem().isEmpty() ? 0 : getRotation() % 8 + 1`.
    pub fn get_analog_output(&self) -> u8 {
        if self.displayed_item().stack.is_empty() {
            0
        } else {
            self.rotation.load(Ordering::Relaxed) % 8 + 1
        }
    }

    fn track_map(&self, world: &World) -> Option<(i32, Arc<Mutex<MapData>>)> {
        let mut item = self.displayed_item();
        if self.entity.is_removed() {
            return None;
        }
        let previous = item.map_pos?;
        let map_id = item.stack.get_data_component::<MapIdImpl>()?.id;
        let map = world.server.upgrade()?.map_manager.get_map(map_id)?;

        // Framed maps share the tracked decoration limit with banner markers.
        {
            let mut data = map.lock().unwrap_or_else(PoisonError::into_inner);
            if data.tracking_position {
                let pos = self.frame_pos();
                if previous != pos {
                    data.remove_frame(previous);
                    item.map_pos = Some(pos);
                }
                let frame = pumpkin_world::world_info::data_files::MapFrameSaveData {
                    pos,
                    rotation: match self.get_facing() {
                        BlockDirection::South => 0,
                        BlockDirection::West => 90,
                        BlockDirection::North => 180,
                        BlockDirection::East => 270,
                        BlockDirection::Up | BlockDirection::Down => -90,
                    },
                    entity_id: self.entity.entity_id,
                };
                data.track_frame(frame);
            }
        }
        Some((map_id, map))
    }

    /// Sends the framed map's colors to every player in the world that has not
    /// received them yet.
    pub fn send_map_data(&self, world: &World) {
        let Some((map_id, map)) = self.track_map(world) else {
            return;
        };
        for player in world.players.load().iter() {
            let payload = {
                let mut map_data = map.lock().unwrap_or_else(PoisonError::into_inner);
                map_data.take_colors_for(player.entity_id()).map(|colors| {
                    (
                        map_data.scale,
                        map_data.tracking_position,
                        map_data.locked,
                        map_data.decoration_icons().collect::<Vec<_>>(),
                        colors,
                    )
                })
            };
            let Some((scale, tracking_position, locked, icons, colors)) = payload else {
                continue;
            };
            player.try_send_client_packet(&CMapItemData {
                map_id: VarInt(map_id),
                scale,
                tracking_position,
                locked,
                icons: Some(&icons),
                data: Some(MapPatch {
                    columns: 128,
                    rows: 128,
                    x: 0,
                    z: 0,
                    data: &*colors,
                }),
            });
        }
    }

    pub fn drop_item(&self, caused_by: Option<&dyn EntityBase>, with_frame: bool) {
        if self.is_fixed() {
            return;
        }

        let item_stack = self.replace_item(ItemStack::EMPTY.clone());
        let item_serializer = ItemStackSerializer::from(ItemStack::EMPTY.clone());
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::item_frame::ITEM,
            item_serializer,
        );

        let is_creative_player = caused_by.is_some_and(|s| {
            s.cast_any()
                .downcast_ref::<Player>()
                .is_some_and(Player::is_creative)
        });

        if is_creative_player
            || !self
                .entity
                .world
                .load()
                .level_info
                .load()
                .game_rules
                .entity_drops
        {
            return;
        }

        let y_item_offset = if self.get_facing() == BlockDirection::Down {
            -0.25
        } else {
            0.0
        };
        let offset = Vector3::new(0.0, y_item_offset, 0.0);
        if with_frame {
            self.entity
                .spawn_at_location_with_offset(self.get_frame_item_stack_with_data(), offset);
        }

        if !item_stack.is_empty() {
            let drop_chance = self.item_drop_chance.load();
            if rand::random::<f32>() < drop_chance {
                self.entity
                    .spawn_at_location_with_offset(item_stack, offset);
            }
        }
    }
}

impl EntityBase for ItemFrameEntity {
    fn on_remove(&self, reason: crate::entity::RemovalReason) {
        if reason.should_destroy() {
            self.remove_framed_map(&mut self.displayed_item());
        }
    }

    fn ignore_explosion(
        &self,
        explosion: &crate::world::Explosion<'_>,
        world: &crate::world::World,
    ) -> bool {
        super::attachment_ignores_explosion(explosion, world)
    }

    fn can_hit(&self) -> bool {
        true
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let item = self.displayed_item();
        if let Some(item_compound) = item.stack.to_nbt() {
            nbt.put_compound("Item", item_compound);
        }
        nbt.put_float("ItemDropChance", self.item_drop_chance.load());
        nbt.put_byte("ItemRotation", self.rotation.load(Ordering::Relaxed) as i8);
        nbt.put_byte("Facing", self.facing.load(Ordering::Relaxed) as i8);
        nbt.put_bool("Invisible", self.invisible.load(Ordering::Relaxed));
        nbt.put_bool("Fixed", self.fixed.load(Ordering::Relaxed));
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        let stack = nbt
            .get_compound("Item")
            .and_then(ItemStack::read_item_stack)
            .unwrap_or_else(|| ItemStack::EMPTY.clone());
        self.replace_item(stack);
        self.rotation.store(
            (nbt.get_byte("ItemRotation").unwrap_or(0) as u8) % 8,
            Ordering::Relaxed,
        );
        let facing = nbt.get_byte("Facing").unwrap_or(0) as u8 % 6;
        self.facing.store(facing, Ordering::Relaxed);
        // The spawn packet's data field carries the frame's direction.
        self.entity.data.store(i32::from(facing), Ordering::Relaxed);
        self.item_drop_chance
            .store(nbt.get_float("ItemDropChance").unwrap_or(1.0));
        self.invisible.store(
            nbt.get_bool("Invisible").unwrap_or(false),
            Ordering::Relaxed,
        );
        self.fixed
            .store(nbt.get_bool("Fixed").unwrap_or(false), Ordering::Relaxed);
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    /// Vanilla `HangingEntity.trackingPosition` (MC-311788): the block the frame
    /// hangs in. The client places the frame from it.
    fn tracking_position(&self) -> Vector3<f64> {
        super::hanging_block(self.entity.pos.load(), self.get_facing(), 1, 1)
            .0
            .to_f64()
    }

    /// Vanilla `BlockAttachedEntity.setPos`: it hangs in the block containing the
    /// target and takes its place there.
    fn teleport_with_cause(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: Arc<World>,
        cause: TeleportCause,
    ) -> Option<Vector3<f64>> {
        let position = self.entity.fire_teleport_event(position)?;
        let position =
            super::hanging_position(BlockPos::floored_v(position), self.get_facing(), 1, 1);
        let moved = self
            .entity
            .teleport_and_return(position, yaw, pitch, &world, cause)?;
        // A save can run before the next periodic map update.
        match moved {
            crate::entity::Teleported::WithinWorld => {
                let _ = self.track_map(&world);
            }
            crate::entity::Teleported::ToWorld(replacement) => {
                self.remove_framed_map(&mut self.displayed_item());
                if let Some(frame) = replacement.cast_any().downcast_ref::<Self>() {
                    let _ = frame.track_map(&world);
                }
            }
        }
        Some(position)
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn init_data_tracker(&self) {
        let item_serializer = ItemStackSerializer::from(self.get_item());
        let rotation = self.get_rotation() as i32;

        self.entity.set_synced_data(
            pumpkin_data::tracked_data::item_frame::ITEM,
            item_serializer,
        );
        self.entity
            .set_synced_data(pumpkin_data::tracked_data::item_frame::ROTATION, rotation);
    }

    fn send_java_spawn_packets(
        &self,
        client: &crate::net::java::JavaClient,
        send: &mut dyn FnMut(bytes::Bytes),
    ) {
        let spawn_packet = self.entity.create_spawn_packet();
        if let Ok(data) = client.serialize_packet(&spawn_packet) {
            send(data);
        }

        let ver = pumpkin_data::packet::CURRENT_MC_VERSION;
        let item_serializer = ItemStackSerializer::from(self.get_item());
        let rotation = self.get_rotation() as i32;

        let mut data = Vec::new();
        let meta_item = Metadata::new(
            pumpkin_data::tracked_data::item_frame::ITEM,
            item_serializer,
        );
        let meta_rot = Metadata::new(pumpkin_data::tracked_data::item_frame::ROTATION, rotation);

        if meta_item.write(&mut data, &ver).is_ok() && meta_rot.write(&mut data, &ver).is_ok() {
            data.push(255);
            let meta_packet = CSetEntityMetadata::new(self.entity.entity_id.into(), data.into());
            if let Ok(meta_data) = client.serialize_packet(&meta_packet) {
                send(meta_data);
            }
        }
    }

    fn interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        if self.is_fixed() {
            return false;
        }

        let frame_has_item = !self.get_item().is_empty();
        let has_held_item = !item_stack.is_empty();

        if frame_has_item {
            let new_rot = self.get_rotation() + 1;
            self.set_rotation(new_rot, true);
            self.entity.play_sound(self.get_rotate_item_sound());
            true
        } else if has_held_item && !self.entity.removed.load(Ordering::Relaxed) {
            let mut new_stack = item_stack.clone();
            new_stack.item_count = 1;
            self.set_item(new_stack, true);

            if !player.is_creative() {
                item_stack.decrement(1);
            }
            true
        } else {
            false
        }
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        _amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let fixed = self.is_fixed();
        if self.entity.is_invulnerable_to(&damage_type, cause)
            || (fixed
                && !damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY)
                && !cause
                    .and_then(EntityBase::get_player)
                    .is_some_and(Player::is_creative))
        {
            return false;
        }
        let remove_item = !fixed
            && !damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_EXPLOSION)
            && !self.get_item().is_empty();
        if remove_item {
            self.drop_item(cause, false);
        } else {
            if super::mob_damage_blocked(&self.entity, cause)
                || !super::kill_with_damage(self, &self.last_damage, cause)
            {
                return false;
            }
            self.entity.play_sound(self.get_break_sound());
            self.drop_item(cause, true);
        }
        self.entity.world.load().emit_game_event_with_context(
            pumpkin_data::game_event::GameEvent::BlockChange.name(),
            self.entity.pos.load(),
            &crate::world::game_event::GameEventContext::new(cause, None),
        );
        if remove_item {
            self.entity.play_sound(self.get_remove_item_sound());
        }
        true
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        self.entity.tick(caller, server);
        if super::support_check_due(&self.ticks_since_last_check)
            && !self.entity.is_removed()
            && self.survives() == Some(false)
            && self.entity.world.load().discard_entity(self)
        {
            // Vanilla `ItemFrame.dropItem(level, null)`.
            self.entity.play_sound(self.get_break_sound());
            self.drop_item(None, true);
            self.entity.world.load().emit_game_event_with_context(
                pumpkin_data::game_event::GameEvent::BlockChange.name(),
                self.entity.pos.load(),
                &GameEventContext::new(None, None),
            );
        }
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}
