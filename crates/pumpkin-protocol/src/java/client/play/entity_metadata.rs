use std::io::{Cursor, Write};

use pumpkin_data::{
    meta_data_type::MetaDataType,
    packet::clientbound::play::SET_ENTITY_DATA,
    tracked_data::{TrackedData, TrackedId},
};
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::{
    ClientPacket, VarInt,
    codec::var_long::VarLong,
    ser::{NetworkReadExt, NetworkWriteExt, WritingError},
};

pub trait MetadataSerializer {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError>;
}

impl<T: MetadataSerializer + ?Sized> MetadataSerializer for &T {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        (*self).write_metadata(writer, version)
    }
}

/// Updates the "Data Tracker" values for an entity.
///
/// Entity Metadata (or `DataWatchers`) controls persistent visual states that
/// don't require a full packet to update, such as whether an entity is on fire,
/// crouching, glowing, or the custom name displayed above its head.
#[java_packet(SET_ENTITY_DATA)]
pub struct CSetEntityMetadata {
    /// The Entity ID of the entity whose metadata is being updated.
    pub entity_id: VarInt,
    /// A serialized collection of metadata entries.
    /// Ends with a terminal byte (0xFF).
    pub metadata: Box<[u8]>,
}

impl CSetEntityMetadata {
    #[must_use]
    pub const fn new(entity_id: VarInt, metadata: Box<[u8]>) -> Self {
        Self {
            entity_id,
            metadata,
        }
    }
}

impl ClientPacket for CSetEntityMetadata {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version < JavaMinecraftVersion::V_1_8 {
            write.write_i32_be(self.entity_id.0)?;
        } else {
            write.write_var_int(&self.entity_id)?;
        }

        write.write_slice(&self.metadata)
    }
}

impl<'a> crate::ServerPacket<'a> for CSetEntityMetadata {
    fn read(
        bytebuf: &mut &'a [u8],
        version: &JavaMinecraftVersion,
    ) -> Result<Self, crate::ser::ReadingError> {
        use crate::ser::{NetworkReadExt, NetworkReadSliceExt};
        let entity_id = if *version <= JavaMinecraftVersion::V_1_7_6 {
            VarInt(bytebuf.get_i32_be()?)
        } else {
            bytebuf.get_var_int()?
        };
        let metadata = bytebuf.read_remaining_slice_borrowed(usize::MAX)?;
        Ok(Self {
            entity_id,
            metadata: metadata.into(),
        })
    }
}

pub struct Metadata<T> {
    pub index: TrackedId,
    pub r#type: MetaDataType,
    pub value: T,
}

impl<T> Metadata<T> {
    pub const fn new(tracked: TrackedData, value: T) -> Self {
        Self {
            index: tracked.id,
            r#type: tracked.r#type,
            value,
        }
    }

    pub const fn new_raw(index: TrackedId, r#type: MetaDataType, value: T) -> Self {
        Self {
            index,
            r#type,
            value,
        }
    }

    pub fn write<W: std::io::Write>(
        &self,
        mut writer: W,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError>
    where
        T: MetadataSerializer,
    {
        let resolved_index = self.index.get(version);

        if resolved_index == 255 {
            return Ok(());
        }

        let remapped_type_id = self.r#type.id(*version);
        if remapped_type_id < 0 {
            // Metadata type does not exist in this protocol version.
            return Ok(());
        }

        if self.r#type == MetaDataType::PARTICLES {
            let encoded = encode_particles_metadata(&self.value, *version)?;
            writer.write_u8(resolved_index)?;
            writer.write_var_int(&VarInt(remapped_type_id))?;
            writer.write_slice(&encoded)?;
            return Ok(());
        }

        writer.write_u8(resolved_index)?;
        writer.write_var_int(&VarInt(remapped_type_id))?;

        if self.r#type == MetaDataType::BLOCK_STATE
            || self.r#type == MetaDataType::OPTIONAL_BLOCK_STATE
        {
            if *version >= JavaMinecraftVersion::V_1_9 {
                self.value.write_metadata(&mut writer, version)?;
            } else {
                let mut serialized_value = Vec::new();
                self.value.write_metadata(&mut serialized_value, version)?;

                let mut cursor = Cursor::new(serialized_value);
                let decoded_state = VarInt::decode(&mut cursor).map_err(|e| {
                    WritingError::Message(format!("Failed to decode block state metadata: {e}"))
                })?;
                writer.write_i32(decoded_state.0)?;
            }
            return Ok(());
        }

        if self.r#type == MetaDataType::ITEM_STACK {
            self.value.write_metadata(&mut writer, version)?;
            return Ok(());
        }

        if self.r#type == MetaDataType::PARTICLE {
            let mut serialized_value = Vec::new();
            self.value.write_metadata(&mut serialized_value, version)?;

            let mut cursor = Cursor::new(serialized_value);
            let particle_id = VarInt::decode(&mut cursor).map_err(|e| {
                WritingError::Message(format!("Failed to decode particle metadata: {e}"))
            })?;
            writer.write_var_int(&particle_id)?;

            let remainder_start = cursor.position() as usize;
            let inner = cursor.into_inner();
            writer.write_slice(&inner[remainder_start..])?;
            return Ok(());
        }

        self.value.write_metadata(&mut writer, version)?;

        Ok(())
    }
}

fn encode_particles_metadata<T: MetadataSerializer>(
    value: &T,
    version: JavaMinecraftVersion,
) -> Result<Vec<u8>, WritingError> {
    let mut serialized_value = Vec::new();
    value.write_metadata(&mut serialized_value, &version)?;

    let mut input = serialized_value.as_slice();
    let count = input.get_var_int().map_err(|e| {
        WritingError::Message(format!("Failed to decode effect particle count: {e}"))
    })?;
    if count.0 < 0 {
        return Err(WritingError::Message(format!(
            "Negative effect particle count: {}",
            count.0
        )));
    }

    let mut encoded = Vec::with_capacity(serialized_value.len());
    encoded.write_var_int(&count)?;
    for _ in 0..count.0 {
        let particle_id = input.get_var_int().map_err(|e| {
            WritingError::Message(format!("Failed to decode effect particle id: {e}"))
        })?;
        let options = super::particle::read_options(particle_id, &mut input).map_err(|e| {
            WritingError::Message(format!("Failed to decode effect particle options: {e}"))
        })?;
        encoded.write_var_int(&particle_id)?;
        encoded.write_slice(options)?;
    }
    if !input.is_empty() {
        return Err(WritingError::Message(format!(
            "Trailing bytes in effect particle metadata: {}",
            input.len()
        )));
    }
    Ok(encoded)
}

impl MetadataSerializer for bool {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_bool(*self)
    }
}

impl MetadataSerializer for i8 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_i8(*self)
    }
}

impl MetadataSerializer for u8 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_u8(*self)
    }
}

impl MetadataSerializer for i16 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_i16(*self)
    }
}

impl MetadataSerializer for u16 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_u16(*self)
    }
}

impl MetadataSerializer for i32 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version >= JavaMinecraftVersion::V_1_9 {
            writer.write_var_int(&VarInt(*self))
        } else {
            writer.write_i32(*self)
        }
    }
}

impl MetadataSerializer for u32 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version >= JavaMinecraftVersion::V_1_9 {
            writer.write_var_int(&VarInt(*self as i32))
        } else {
            writer.write_u32(*self)
        }
    }
}

impl MetadataSerializer for i64 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version >= JavaMinecraftVersion::V_1_9 {
            writer.write_var_long(&VarLong(*self))
        } else {
            writer.write_i64_be(*self)
        }
    }
}

impl MetadataSerializer for u64 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version >= JavaMinecraftVersion::V_1_9 {
            writer.write_var_long(&VarLong(*self as i64))
        } else {
            writer.write_u64_be(*self)
        }
    }
}

impl MetadataSerializer for VarLong {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version >= JavaMinecraftVersion::V_1_9 {
            writer.write_var_long(self)
        } else {
            writer.write_i64_be(self.0)
        }
    }
}

impl MetadataSerializer for f32 {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_f32(*self)
    }
}

impl MetadataSerializer for VarInt {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_var_int(self)
    }
}

impl MetadataSerializer for String {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_string(self)
    }
}

impl MetadataSerializer for pumpkin_util::text::TextComponent {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version < JavaMinecraftVersion::V_1_20_3 {
            let json = self.to_json_for_version(version);
            writer.write_string(&json)
        } else {
            writer.write_slice(&self.encode_for_version(version))
        }
    }
}

impl MetadataSerializer for Option<pumpkin_util::text::TextComponent> {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if let Some(text) = self {
            writer.write_bool(true)?;
            text.write_metadata(writer, version)?;
        } else {
            writer.write_bool(false)?;
        }
        Ok(())
    }
}

impl MetadataSerializer for crate::codec::item_stack_seralizer::ItemStackSerializer<'_> {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        self.write_with_version(writer, version)
    }
}

impl MetadataSerializer for Option<String> {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if let Some(s) = self {
            writer.write_bool(true)?;
            writer.write_string(s)?;
        } else {
            writer.write_bool(false)?;
        }
        Ok(())
    }
}

impl MetadataSerializer for pumpkin_util::math::vector3::Vector3<f32> {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_f32(self.x)?;
        writer.write_f32(self.y)?;
        writer.write_f32(self.z)
    }
}

impl MetadataSerializer for [f32; 4] {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_f32(self[0])?;
        writer.write_f32(self[1])?;
        writer.write_f32(self[2])?;
        writer.write_f32(self[3])
    }
}

impl MetadataSerializer for pumpkin_util::math::position::BlockPos {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if *version >= JavaMinecraftVersion::V_1_9 {
            writer.write_block_pos(self, version)
        } else {
            writer.write_i32(self.0.x)?;
            writer.write_i32(self.0.y)?;
            writer.write_i32(self.0.z)
        }
    }
}

impl MetadataSerializer for Option<pumpkin_util::math::position::BlockPos> {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if let Some(pos) = self {
            writer.write_bool(true)?;
            pos.write_metadata(writer, version)?;
        } else {
            writer.write_bool(false)?;
        }
        Ok(())
    }
}

impl MetadataSerializer for crate::codec::optional_int::OptionalInt {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        let val = self.0.map_or(0, |id| id + 1);
        if *version >= JavaMinecraftVersion::V_1_9 {
            writer.write_var_int(&VarInt(val))
        } else {
            writer.write_i32(val)
        }
    }
}

impl MetadataSerializer for uuid::Uuid {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        writer.write_uuid(self)
    }
}

impl MetadataSerializer for Option<uuid::Uuid> {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if let Some(uuid) = self {
            writer.write_bool(true)?;
            writer.write_uuid(uuid)?;
        } else {
            writer.write_bool(false)?;
        }
        Ok(())
    }
}

impl MetadataSerializer for pumpkin_data::data_component_impl::ProfileImpl {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        use crate::codec::data_component::DataComponentCodec;
        self.serialize(writer)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use pumpkin_data::{meta_data_type::MetaDataType, particle::Particle};
    use pumpkin_util::version::JavaMinecraftVersion;

    use crate::{VarInt, ser::NetworkWriteExt};

    use super::{Metadata, MetadataSerializer};

    #[derive(Clone, Copy)]
    struct ParticleMetadata {
        particle_id: VarInt,
        data: [u8; 4],
    }

    impl MetadataSerializer for ParticleMetadata {
        fn write_metadata(
            &self,
            writer: &mut impl std::io::Write,
            _version: &JavaMinecraftVersion,
        ) -> Result<(), crate::WritingError> {
            writer.write_var_int(&self.particle_id)?;
            writer.write_slice(&self.data)
        }
    }

    fn encoded_particle(version: JavaMinecraftVersion) -> (VarInt, Vec<u8>) {
        let particle_data = [0x12, 0x34, 0x56, 0x78];
        let particle = ParticleMetadata {
            particle_id: VarInt(Particle::ExplosionEmitter as i32),
            data: particle_data,
        };
        let mut bytes = Vec::new();
        Metadata::new(
            pumpkin_data::tracked_data::area_effect_cloud::DATA_PARTICLE,
            particle,
        )
        .write(&mut bytes, &version)
        .unwrap();

        assert_eq!(
            bytes[0],
            pumpkin_data::tracked_data::area_effect_cloud::DATA_PARTICLE.get(&version)
        );
        assert_eq!(bytes[1], MetaDataType::PARTICLE.id(version) as u8);

        let mut cursor = Cursor::new(&bytes[2..]);
        let particle_id = VarInt::decode(&mut cursor).unwrap();
        let mut remainder = Vec::new();
        cursor.read_to_end(&mut remainder).unwrap();
        (particle_id, remainder)
    }

    #[test]
    fn particle_metadata_id_stays_latest_for_26_4() {
        let (particle_id, data) = encoded_particle(JavaMinecraftVersion::V_26_4);

        assert_eq!(particle_id, VarInt(29));
        assert_eq!(data, [0x12, 0x34, 0x56, 0x78]);
    }

    #[test]
    fn int_metadata_encodes_varint_for_1_9_plus_and_i32_for_legacy() {
        let mut buf_modern = Vec::new();
        (-1i32)
            .write_metadata(&mut buf_modern, &JavaMinecraftVersion::V_1_21)
            .unwrap();
        // -1 as VarInt is 5 bytes: 0xFF, 0xFF, 0xFF, 0xFF, 0x0F
        assert_eq!(buf_modern, vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);

        let mut buf_legacy = Vec::new();
        (-1i32)
            .write_metadata(&mut buf_legacy, &JavaMinecraftVersion::V_1_8)
            .unwrap();
        // -1 as i32 BE is 4 bytes: 0xFF, 0xFF, 0xFF, 0xFF
        assert_eq!(buf_legacy, vec![0xFF, 0xFF, 0xFF, 0xFF]);
    }

    #[test]
    fn block_pos_metadata_encodes_packed_for_1_9_plus_and_three_ints_for_legacy() {
        let pos = pumpkin_util::math::position::BlockPos(
            pumpkin_util::math::vector3::Vector3::new(10, 20, 30),
        );

        let mut buf_modern = Vec::new();
        pos.write_metadata(&mut buf_modern, &JavaMinecraftVersion::V_1_21)
            .unwrap();
        assert_eq!(buf_modern.len(), 8); // packed i64

        let mut buf_legacy = Vec::new();
        pos.write_metadata(&mut buf_legacy, &JavaMinecraftVersion::V_1_8)
            .unwrap();
        assert_eq!(buf_legacy.len(), 12); // 3 * i32 (12 bytes)
    }

    #[derive(Clone)]
    struct RawParticlesMetadata(Vec<u8>);

    impl MetadataSerializer for RawParticlesMetadata {
        fn write_metadata(
            &self,
            writer: &mut impl std::io::Write,
            _version: &JavaMinecraftVersion,
        ) -> Result<(), crate::WritingError> {
            writer.write_slice(&self.0)
        }
    }

    #[test]
    fn effect_particles_mix_optionless_and_colored_entries() {
        // Count = 2, Infested (id 41, 0 option bytes), EntityEffect (id 28, ARGB 0xFFCD5CAB).
        let raw = vec![
            2,
            Particle::Infested as u8,
            Particle::EntityEffect as u8,
            0xFF,
            0xCD,
            0x5C,
            0xAB,
        ];
        let mut bytes = Vec::new();
        Metadata::new(
            pumpkin_data::tracked_data::living_entity::EFFECT_PARTICLES,
            RawParticlesMetadata(raw),
        )
        .write(&mut bytes, &JavaMinecraftVersion::V_26_4_1)
        .unwrap();

        assert_eq!(
            bytes,
            vec![
                pumpkin_data::tracked_data::living_entity::EFFECT_PARTICLES
                    .get(&JavaMinecraftVersion::V_26_4_1),
                MetaDataType::PARTICLES.id(JavaMinecraftVersion::V_26_4_1) as u8,
                2,
                Particle::Infested as u8,
                Particle::EntityEffect as u8,
                0xFF,
                0xCD,
                0x5C,
                0xAB,
            ]
        );
    }

    #[test]
    fn effect_particles_error_leaves_output_buffer_untouched() {
        // EntityEffect requires 4 color bytes; providing only 3 must fail without writing header bytes.
        let raw = vec![1, Particle::EntityEffect as u8, 0xFF, 0xCD, 0x5C];
        let mut bytes = Vec::new();
        let err = Metadata::new(
            pumpkin_data::tracked_data::living_entity::EFFECT_PARTICLES,
            RawParticlesMetadata(raw),
        )
        .write(&mut bytes, &JavaMinecraftVersion::V_26_4_1);

        assert!(err.is_err());
        assert!(bytes.is_empty());
    }
}
