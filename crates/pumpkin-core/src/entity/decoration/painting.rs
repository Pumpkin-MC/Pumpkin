use core::f32;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase, living::LivingEntity};
use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::world::World;
use pumpkin_data::BlockDirection;
use pumpkin_data::damage::DamageType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::painting_variant::PaintingVariant;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::Metadata;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::version::JavaMinecraftVersion;
use std::sync::Arc;

/// The world stores a painting facing as a horizontal value: 0 south, 1 west,
/// 2 north, 3 east (`Direction.get2DDataValue`). The entity data, and the spawn
/// packet built from it, use the 3D index instead: north 2, south 3, west 4,
/// east 5. Sending the raw horizontal value makes the client read 0 as down,
/// fail the horizontal check in `HangingEntity.setDirection` and disconnect.
const fn facing_from_horizontal(value: u8) -> BlockDirection {
    match value & 3 {
        1 => BlockDirection::West,
        2 => BlockDirection::North,
        3 => BlockDirection::East,
        _ => BlockDirection::South,
    }
}

const PAINTING_SIZE: std::ops::RangeInclusive<u32> = 1..=16;

/// Vanilla reads the field with `getByte`, which yields 0 (south) when it is
/// absent, so a partial entity file keeps a horizontal default.
fn facing_from_nbt(nbt: &NbtCompound) -> BlockDirection {
    facing_from_horizontal(nbt.get_byte("facing").unwrap_or(0) as u8)
}

const fn facing_to_horizontal(direction: BlockDirection) -> u8 {
    match direction {
        BlockDirection::West => 1,
        BlockDirection::North => 2,
        BlockDirection::East => 3,
        _ => 0,
    }
}

pub struct PaintingEntity {
    pub(crate) last_damage: std::sync::OnceLock<super::LastDamage>,
    pub entity: Entity,
    variant: AtomicU64,
}

const fn pack_variant(id: u32, width: u32, height: u32) -> u64 {
    ((id as u64) << 32) | ((width as u64) << 16) | height as u64
}

impl PaintingEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Self {
        let variant = PaintingVariant::Alban;
        let size = Self::dimensions_for(&entity.world.load(), variant.asset_id())
            .unwrap_or((variant.width(), variant.height()));
        Self::new_with_variant(entity, variant, size)
    }

    #[must_use]
    pub const fn new_with_variant(
        entity: Entity,
        variant: PaintingVariant,
        (width, height): (u32, u32),
    ) -> Self {
        Self {
            last_damage: std::sync::OnceLock::new(),
            entity,
            variant: AtomicU64::new(pack_variant(variant.id(), width, height)),
        }
    }

    #[must_use]
    pub fn variant(&self) -> PaintingVariant {
        let id = self.variant_id();
        PaintingVariant::all()
            .get(id as usize)
            .copied()
            .unwrap_or(PaintingVariant::Alban)
    }

    fn variant_id(&self) -> u32 {
        (self.variant.load(Ordering::Relaxed) >> 32) as u32
    }

    #[must_use]
    pub fn dimensions(&self) -> (u32, u32) {
        let packed = self.variant.load(Ordering::Relaxed);
        ((packed >> 16) as u32 & 0xFFFF, packed as u32 & 0xFFFF)
    }

    fn dimensions_of(&self, id: u32) -> Option<(u32, u32)> {
        let name = self
            .entity
            .resolve_dynamic_entry_id("minecraft:painting_variant", id, |id| {
                PaintingVariant::all()
                    .get(id as usize)
                    .map_or_else(String::new, |variant| variant.asset_id().to_string())
            });
        Self::dimensions_for(&self.entity.world.load(), &name)
    }

    fn store_variant(&self, id: u32, (width, height): (u32, u32)) {
        self.variant
            .store(pack_variant(id, width, height), Ordering::Relaxed);
        self.sync_variant();
    }

    pub fn set_variant(&self, variant: PaintingVariant) {
        if let Some(size) = Self::dimensions_for(&self.entity.world.load(), variant.asset_id()) {
            self.store_variant(variant.id(), size);
        }
    }

    /// Painting variant is a Holder with an inline form: 0 = inline data, registry id is sent +1.
    fn variant_holder_id(&self) -> VarInt {
        VarInt(self.variant_id() as i32 + 1)
    }

    pub fn sync_variant(&self) {
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::painting::DATA_PAINTING_VARIANT_ID,
            self.variant_holder_id(),
        );
    }

    /// Calculates the exact floating-point center position for a painting of given width and height (in blocks),
    /// placed on `face` of `location`.
    #[must_use]
    pub fn calculate_center_pos(
        location: BlockPos,
        face: BlockDirection,
        width: u32,
        height: u32,
    ) -> Vector3<f64> {
        super::hanging_position(location.offset(face.to_offset()), face, width, height)
    }

    /// The direction the painting faces, from the spawn packet's data field.
    pub(crate) fn facing(&self) -> BlockDirection {
        BlockDirection::from_index(self.entity.data.load(Ordering::Relaxed) as u8)
            .unwrap_or(BlockDirection::South)
    }

    /// The block the painting hangs in (vanilla `HangingEntity.pos`).
    fn hanging_block(&self, position: Vector3<f64>) -> BlockPos {
        let (width, height) = self.dimensions();
        super::hanging_block(position, self.facing(), width, height)
    }

    #[must_use]
    pub fn dimensions_for(world: &crate::world::World, name: &str) -> Option<(u32, u32)> {
        let builtin = PaintingVariant::from_name(name);
        let key = builtin.map_or(name, |variant| variant.asset_id());
        let registered = world.server.upgrade().and_then(|server| {
            server
                .datapack_manager
                .get_dynamic_registry_entry_data("minecraft:painting_variant", key)
        });
        let Some(bytes) = registered else {
            return builtin.map(|variant| (variant.width(), variant.height()));
        };
        let mut cursor = std::io::Cursor::new(bytes);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        let nbt = pumpkin_nbt::Nbt::read_unnamed(&mut reader).ok()?;
        let width = u32::try_from(nbt.root_tag.get("width")?.as_numeric_int()?).ok()?;
        let height = u32::try_from(nbt.root_tag.get("height")?.as_numeric_int()?).ok()?;
        (PAINTING_SIZE.contains(&width) && PAINTING_SIZE.contains(&height))
            .then_some((width, height))
    }

    /// Checks if a painting of the specified size fits on the wall at `location` facing `face`.
    /// The wall blocks behind the painting must be solid, and the blocks in front must not be solid.
    #[must_use]
    pub fn painting_fits(
        world: &crate::world::World,
        location: BlockPos,
        face: BlockDirection,
        width: u32,
        height: u32,
    ) -> bool {
        let face_ccw = face.rotate_counter_clockwise();
        let ccw_offset = face_ccw.to_offset();
        let face_offset = face.to_offset();

        let k = -((width as i32 - 1) / 2);
        let l = -((height as i32 - 1) / 2);

        for x_idx in 0..width {
            for y_idx in 0..height {
                let wall_pos = BlockPos(Vector3::new(
                    location.0.x + ccw_offset.x * (x_idx as i32 + k),
                    location.0.y + (y_idx as i32 + l),
                    location.0.z + ccw_offset.z * (x_idx as i32 + k),
                ));
                let front_pos = wall_pos.offset(face_offset);

                let wall_state = world.get_block_state(&wall_pos);
                if !wall_state.is_solid() {
                    return false;
                }

                let front_state = world.get_block_state(&front_pos);
                if front_state.is_solid() {
                    return false;
                }
            }
        }
        true
    }

    /// Chooses a placeable painting variant that fits the wall at `location` facing `face`.
    /// Matches vanilla Minecraft: filters to variants that fit, selects the subset with
    /// the largest area (width * height), and randomly picks one from that subset.
    #[must_use]
    pub fn choose_variant(
        world: &crate::world::World,
        location: BlockPos,
        face: BlockDirection,
    ) -> Option<(PaintingVariant, (u32, u32))> {
        use rand::seq::IndexedRandom;

        let mut fitting_variants = Vec::new();
        let mut max_area = 0;

        for &variant in PaintingVariant::all_placeable() {
            let Some((width, height)) = Self::dimensions_for(world, variant.asset_id()) else {
                continue;
            };
            if Self::painting_fits(world, location, face, width, height) {
                let area = width * height;
                if area > max_area {
                    max_area = area;
                    fitting_variants.clear();
                    fitting_variants.push((variant, (width, height)));
                } else if area == max_area {
                    fitting_variants.push((variant, (width, height)));
                }
            }
        }

        let mut rng = rand::rng();
        fitting_variants.choose(&mut rng).copied()
    }

    fn drop_painting(&self, caused_by: Option<&dyn EntityBase>) {
        let entity = &self.entity;
        let world = entity.world.load();
        world.play_sound(
            Sound::EntityPaintingBreak,
            SoundCategory::Blocks,
            &entity.pos.load(),
        );

        let is_creative = caused_by.is_some_and(|c| {
            c.cast_any()
                .downcast_ref::<Player>()
                .is_some_and(Player::is_creative)
        });

        if !is_creative {
            world.drop_stack(&entity.block_pos.load(), ItemStack::new(1, &Item::PAINTING));
        }
    }
}

impl EntityBase for PaintingEntity {
    fn ignore_explosion(
        &self,
        explosion: &crate::world::Explosion<'_>,
        world: &crate::world::World,
    ) -> bool {
        super::attachment_ignores_explosion(explosion, world)
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let index = self.entity.data.load(Ordering::Relaxed) as u8;
        let direction = BlockDirection::from_index(index).unwrap_or(BlockDirection::South);
        nbt.put_byte("facing", facing_to_horizontal(direction) as i8);
        let variant_id = self.variant_id();
        let variant_str =
            self.entity
                .resolve_dynamic_entry_id("minecraft:painting_variant", variant_id, |_id| {
                    self.variant().asset_id().to_string()
                });
        nbt.put_string("variant", variant_str);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        let facing = facing_from_nbt(nbt);
        self.entity
            .data
            .store(i32::from(facing.to_index()), Ordering::Relaxed);
        if let Some(variant_str) = nbt
            .get_string("variant")
            .or_else(|| nbt.get_string("Motive"))
            && let Some(raw_id) =
                self.entity
                    .resolve_dynamic_raw_id("minecraft:painting_variant", variant_str, |n| {
                        PaintingVariant::from_name(n).map(|v| v.id())
                    })
        {
            let size = self
                .dimensions_of(raw_id)
                .unwrap_or_else(|| self.dimensions());
            self.store_variant(raw_id, size);
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    /// Vanilla `HangingEntity.trackingPosition`: the block it hangs in.
    fn tracking_position(&self) -> Vector3<f64> {
        self.hanging_block(self.entity.pos.load()).0.to_f64()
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
        let (width, height) = self.dimensions();
        let position =
            super::hanging_position(BlockPos::floored_v(position), self.facing(), width, height);
        self.entity
            .teleport_and_return(position, yaw, pitch, &world, cause)?;
        Some(position)
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn init_data_tracker(&self) {
        self.sync_variant();
    }

    fn java_spawn_metadata(&self, version: JavaMinecraftVersion) -> Option<Box<[u8]>> {
        let mut metadata = Vec::new();
        Metadata::new(
            pumpkin_data::tracked_data::painting::DATA_PAINTING_VARIANT_ID,
            self.variant_holder_id(),
        )
        .write(&mut metadata, &version)
        .ok()?;
        metadata.push(255);
        Some(metadata.into_boxed_slice())
    }

    fn set_variant_name(&self, name: &str) {
        if let Some(variant) = PaintingVariant::from_name(name) {
            self.set_variant(variant);
        } else if let Some(server) = self.entity.world.load().server.upgrade()
            && let Some(raw_id) = server
                .datapack_manager
                .get_dynamic_registry_raw_id("minecraft:painting_variant", name)
            && let Some(size) = self.dimensions_of(raw_id)
        {
            self.store_variant(raw_id, size);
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
        if self.entity.is_invulnerable_to(&damage_type, cause)
            || super::mob_damage_blocked(&self.entity, cause)
        {
            return false;
        }
        if super::kill_with_damage(self, &self.last_damage, cause) {
            self.drop_painting(cause);
        }
        true
    }

    fn can_hit(&self) -> bool {
        self.entity.is_alive()
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_and_3d_facings_round_trip() {
        for horizontal in 0u8..4 {
            let direction = facing_from_horizontal(horizontal);
            assert!(direction.is_horizontal(), "{direction:?} is vertical");
            assert_eq!(facing_to_horizontal(direction), horizontal);
        }
    }

    #[test]
    fn south_two_is_not_down_zero() {
        // The old bug: south (0 in the world file) was sent as index 0, which the
        // client reads as down and rejects.
        assert_eq!(facing_from_horizontal(0), BlockDirection::South);
        assert_eq!(facing_from_horizontal(0).to_index(), 3);
    }

    #[test]
    fn missing_facing_defaults_to_south() {
        let nbt = NbtCompound::new();
        assert_eq!(facing_from_nbt(&nbt), BlockDirection::South);
        assert_eq!(facing_from_nbt(&nbt).to_index(), 3);

        let mut with_facing = NbtCompound::new();
        with_facing.put_byte("facing", 1);
        assert_eq!(facing_from_nbt(&with_facing), BlockDirection::West);
    }

    #[test]
    fn out_of_range_values_wrap_into_horizontal_directions() {
        assert!(facing_from_horizontal(4).is_horizontal());
        assert!(facing_from_horizontal(255).is_horizontal());
    }

    #[test]
    fn calculate_center_pos_works() {
        let location = BlockPos(Vector3::new(10, 64, 20));

        // 1x1 painting facing North: placed against block at (10, 64, 20)
        let pos_1x1 = PaintingEntity::calculate_center_pos(location, BlockDirection::North, 1, 1);
        assert_eq!(pos_1x1.x, 10.5);
        assert_eq!(pos_1x1.y, 64.5);
        assert!((pos_1x1.z - 19.96875).abs() < 1e-6);

        // 2x1 painting facing North: width is 2, shifts along counter-clockwise (West = -X)
        let pos_2x1 = PaintingEntity::calculate_center_pos(location, BlockDirection::North, 2, 1);
        assert_eq!(pos_2x1.x, 10.0);
        assert_eq!(pos_2x1.y, 64.5);
        assert!((pos_2x1.z - 19.96875).abs() < 1e-6);

        // 2x2 painting facing North: height is 2, shifts +0.5 along Y
        let pos_2x2 = PaintingEntity::calculate_center_pos(location, BlockDirection::North, 2, 2);
        assert_eq!(pos_2x2.x, 10.0);
        assert_eq!(pos_2x2.y, 65.0);
        assert!((pos_2x2.z - 19.96875).abs() < 1e-6);

        // 4x4 painting facing North
        let pos_4x4 = PaintingEntity::calculate_center_pos(location, BlockDirection::North, 4, 4);
        assert_eq!(pos_4x4.x, 10.0);
        assert_eq!(pos_4x4.y, 65.0);
        assert!((pos_4x4.z - 19.96875).abs() < 1e-6);

        // 1x1 painting facing South: placed on south face of (10, 64, 20) -> target is (10, 64, 21)
        let pos_south = PaintingEntity::calculate_center_pos(location, BlockDirection::South, 1, 1);
        assert_eq!(pos_south.x, 10.5);
        assert_eq!(pos_south.y, 64.5);
        assert!((pos_south.z - 21.03125).abs() < 1e-6);
    }

    #[test]
    fn variant_resolution() {
        assert_eq!(
            PaintingVariant::from_name("minecraft:kebab"),
            Some(PaintingVariant::Kebab)
        );
        assert_eq!(
            PaintingVariant::from_name("kebab"),
            Some(PaintingVariant::Kebab)
        );
        assert_eq!(PaintingVariant::from_name("invalid"), None);
        assert_eq!(PaintingVariant::Kebab.asset_id(), "minecraft:kebab");
    }
}
