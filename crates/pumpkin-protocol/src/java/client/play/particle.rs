use std::io::Write;

use pumpkin_data::{
    BlockStateId,
    game_event::PositionSourceType,
    packet::clientbound::play::LEVEL_PARTICLES,
    particle::{Particle, ParticleField},
};
use pumpkin_macros::java_packet;
use pumpkin_util::{math::vector3::Vector3, version::JavaMinecraftVersion};

use crate::{
    ClientPacket, ServerPacket, VarInt,
    codec::item_stack_seralizer::ItemStackSerializer,
    ser::{NetworkReadExt, NetworkReadSliceExt, NetworkWriteExt, ReadingError, WritingError},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParticleRandomization {
    #[default]
    Default,
    Alternative,
    AlternativeWithSpeed,
}

impl ParticleRandomization {
    fn read(input: &mut &[u8]) -> Result<Self, ReadingError> {
        // ByteBufCodecs.enumCodec falls back to the first variant for unknown IDs.
        Ok(match input.get_var_int()?.0 {
            1 => Self::Alternative,
            2 => Self::AlternativeWithSpeed,
            _ => Self::Default,
        })
    }
}

/// Spawns a cluster of particles at a specific location.
///
/// This is the most versatile visual packet in the protocol. It allows for
/// precise control over particle density, spread, and speed. It can also
/// carry extra data for complex particles like redstone dust (color) or
/// block/item breaking (textures).
#[java_packet(LEVEL_PARTICLES)]
#[derive(Clone, Debug, PartialEq)]
pub struct CParticle<'a> {
    /// Overrides the normal particle distance limit.
    pub force_spawn: bool,
    /// Shows particles even with minimal particle settings.
    pub important: bool,
    /// The absolute center position of the particle cluster.
    pub position: Vector3<f64>,
    /// The maximum distance from the center that particles can spawn.
    pub offset: Vector3<f32>,
    /// The velocity or "spread" speed of the particles.
    pub max_speed: Vector3<f32>,
    pub randomization: ParticleRandomization,
    /// The total number of particles to spawn in this cluster.
    pub particle_count: i32,
    /// The ID of the particle type (e.g., `minecraft:flame`).
    pub particle_id: VarInt,
    /// Extra data required by specific particles (e.g., block states for
    /// `block` particles or RGB values for `dust`).
    pub data: &'a [u8],
}

impl<'a> CParticle<'a> {
    #[expect(clippy::too_many_arguments)]
    #[must_use]
    pub const fn new(
        force_spawn: bool,
        important: bool,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        particle_id: VarInt,
        data: &'a [u8],
    ) -> Self {
        Self {
            force_spawn,
            important,
            position,
            offset,
            max_speed: Vector3::new(max_speed, max_speed, max_speed),
            randomization: ParticleRandomization::Default,
            particle_count,
            particle_id,
            data,
        }
    }
}

#[must_use]
pub const fn particle_name_for_v1_7(particle: pumpkin_data::particle::Particle) -> &'static str {
    use pumpkin_data::particle::Particle::{
        AngryVillager, Block, BlockCrumble, BlockMarker, Bubble, BubbleColumnUp, BubblePop,
        CampfireSignalSmoke, Cloud, Composter, Crit, DamageIndicator, DragonBreath,
        DrippingDripstoneLava, DrippingDripstoneWater, DrippingLava, DrippingWater, Dust,
        DustColorTransition, DustPillar, DustPlume, Effect, Enchant, EnchantedHit, EntityEffect,
        Explosion, ExplosionEmitter, FallingDust, Firework, Fishing, Flame, HappyVillager, Heart,
        InstantEffect, Item, ItemSlime, LargeSmoke, Lava, Mycelium, Note, Poof, Portal, Rain,
        ReversePortal, SmallFlame, Snowflake, SoulFireFlame, Splash, SweepAttack, TotemOfUndying,
        Underwater, Witch,
    };
    match particle {
        ExplosionEmitter => "hugeexplosion",
        Explosion => "largeexplode",
        Poof => "explode",
        Firework => "fireworksSpark",
        Bubble | BubblePop | BubbleColumnUp => "bubble",
        Splash => "splash",
        Fishing => "wake",
        Underwater => "suspended",
        Crit | DamageIndicator | SweepAttack => "crit",
        EnchantedHit => "magicCrit",
        LargeSmoke | CampfireSignalSmoke => "largesmoke",
        InstantEffect => "spell",
        EntityEffect => "mobSpell",
        Effect => "mobSpellAmbient",
        Witch | TotemOfUndying | DragonBreath => "witchMagic",
        DrippingWater | DrippingDripstoneWater => "dripWater",
        DrippingLava | DrippingDripstoneLava => "dripLava",
        AngryVillager => "angryVillager",
        HappyVillager | Composter => "happyVillager",
        Mycelium => "townaura",
        Note => "note",
        Portal | ReversePortal => "portal",
        Enchant => "enchantmenttable",
        Flame | SmallFlame | SoulFireFlame => "flame",
        Lava => "lava",
        Cloud => "cloud",
        Dust | DustColorTransition | DustPillar | DustPlume => "reddust",
        Snowflake => "snowballpoof",
        ItemSlime => "slime",
        Heart => "heart",
        BlockMarker => "barrier",
        Rain => "droplet",
        Item => "iconcrack_",
        Block | BlockCrumble => "blockcrack_",
        FallingDust => "blockdust_",
        _ => "smoke",
    }
}

#[must_use]
pub fn particle_id_from_1_7_name(name: &str) -> i32 {
    match name {
        "explode" => pumpkin_data::particle::Particle::Poof as i32,
        "largeexplode" => pumpkin_data::particle::Particle::Explosion as i32,
        "hugeexplosion" => pumpkin_data::particle::Particle::ExplosionEmitter as i32,
        "fireworksSpark" => pumpkin_data::particle::Particle::Firework as i32,
        "bubble" => pumpkin_data::particle::Particle::Bubble as i32,
        "splash" => pumpkin_data::particle::Particle::Splash as i32,
        "wake" => pumpkin_data::particle::Particle::Fishing as i32,
        "suspended" | "depthsuspend" => pumpkin_data::particle::Particle::Underwater as i32,
        "crit" => pumpkin_data::particle::Particle::Crit as i32,
        "magicCrit" => pumpkin_data::particle::Particle::EnchantedHit as i32,
        "smoke" => pumpkin_data::particle::Particle::Smoke as i32,
        "largesmoke" => pumpkin_data::particle::Particle::LargeSmoke as i32,
        "spell" | "instantSpell" => pumpkin_data::particle::Particle::InstantEffect as i32,
        "mobSpell" => pumpkin_data::particle::Particle::EntityEffect as i32,
        "mobSpellAmbient" => pumpkin_data::particle::Particle::Effect as i32,
        "witchMagic" => pumpkin_data::particle::Particle::Witch as i32,
        "dripWater" => pumpkin_data::particle::Particle::DrippingWater as i32,
        "dripLava" => pumpkin_data::particle::Particle::DrippingLava as i32,
        "angryVillager" => pumpkin_data::particle::Particle::AngryVillager as i32,
        "happyVillager" => pumpkin_data::particle::Particle::HappyVillager as i32,
        "townaura" => pumpkin_data::particle::Particle::Mycelium as i32,
        "note" => pumpkin_data::particle::Particle::Note as i32,
        "portal" => pumpkin_data::particle::Particle::Portal as i32,
        "enchantmenttable" => pumpkin_data::particle::Particle::Enchant as i32,
        "flame" => pumpkin_data::particle::Particle::Flame as i32,
        "lava" => pumpkin_data::particle::Particle::Lava as i32,
        "cloud" => pumpkin_data::particle::Particle::Cloud as i32,
        "reddust" => pumpkin_data::particle::Particle::Dust as i32,
        "snowballpoof" | "snowshovel" => pumpkin_data::particle::Particle::Snowflake as i32,
        "slime" => pumpkin_data::particle::Particle::ItemSlime as i32,
        "heart" => pumpkin_data::particle::Particle::Heart as i32,
        "barrier" => pumpkin_data::particle::Particle::BlockMarker as i32,
        "droplet" => pumpkin_data::particle::Particle::Rain as i32,
        _ => pumpkin_data::particle::Particle::from_name(name).map_or(0, |p| p as i32),
    }
}

// Options precede the flags without a length prefix. Consume exactly the registered
// fields so a truncated payload cannot shift the rest of the packet on write.
pub(super) fn read_options<'a>(id: VarInt, input: &mut &'a [u8]) -> Result<&'a [u8], ReadingError> {
    let particle = u16::try_from(id.0)
        .ok()
        .and_then(Particle::from_id)
        .ok_or_else(|| ReadingError::Message(format!("Unknown particle ID {}", id.0)))?;
    let start = *input;
    for field in particle.option_fields() {
        match field {
            ParticleField::BlockState => {
                let state = input.get_var_int()?.0;
                if !(0..i32::from(BlockStateId::COUNT)).contains(&state) {
                    return Err(ReadingError::Message(format!(
                        "Unknown block state {state}"
                    )));
                }
            }
            ParticleField::VarInt => {
                input.get_var_int()?;
            }
            ParticleField::Int | ParticleField::Float => {
                input.get_i32_be()?;
            }
            ParticleField::Vec3 => {
                input.read_slice_borrowed(size_of::<[f64; 3]>())?;
            }
            ParticleField::ItemStack => {
                ItemStackSerializer::skip_template(input)?;
            }
            ParticleField::PositionSource => {
                let source = input.get_var_int()?.0;
                if source == PositionSourceType::Block.to_id() {
                    input.get_i64_be()?;
                } else if source == PositionSourceType::Entity.to_id() {
                    input.get_var_int()?;
                    input.get_f32_be()?;
                } else {
                    return Err(ReadingError::Message(format!(
                        "Unknown position source {source}"
                    )));
                }
            }
        }
    }
    Ok(&start[..start.len() - input.len()])
}

impl ClientPacket for CParticle<'_> {
    fn write_packet_data(
        &self,
        write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        let mut write = write;

        if *version <= JavaMinecraftVersion::V_1_7_6 {
            let name = pumpkin_data::particle::Particle::from_id(self.particle_id.0 as u16)
                .map_or("smoke", particle_name_for_v1_7);
            write.write_string_bounded(name, 64)?;
        } else if *version < JavaMinecraftVersion::V_1_20_5 {
            if *version >= JavaMinecraftVersion::V_1_19 {
                write.write_var_int(&self.particle_id)?;
            } else {
                write.write_i32_be(self.particle_id.0)?;
            }
        } else if *version >= JavaMinecraftVersion::V_26_3 {
            let mut options = self.data;
            read_options(self.particle_id, &mut options)
                .map_err(|err| WritingError::Message(format!("Invalid particle options: {err}")))?;
            if !options.is_empty() {
                return Err(WritingError::Message("Trailing particle options".into()));
            }
            // The particle moved back to the front of the packet in 26.3
            write.write_var_int(&self.particle_id)?;
            write.write_slice(self.data)?;
        }

        if *version >= JavaMinecraftVersion::V_26_3 {
            write.write_bool(self.force_spawn)?;
            write.write_bool(self.important)?;
        } else {
            if *version >= JavaMinecraftVersion::V_1_8 {
                write.write_bool(self.important)?;
            }
            if *version >= JavaMinecraftVersion::V_1_21_4 {
                write.write_bool(self.force_spawn)?;
            }
        }

        if *version >= JavaMinecraftVersion::V_1_15 {
            write.write_f64_be(self.position.x)?;
            write.write_f64_be(self.position.y)?;
            write.write_f64_be(self.position.z)?;
        } else {
            write.write_f32_be(self.position.x as f32)?;
            write.write_f32_be(self.position.y as f32)?;
            write.write_f32_be(self.position.z as f32)?;
        }

        write.write_f32_be(self.offset.x)?;
        write.write_f32_be(self.offset.y)?;
        write.write_f32_be(self.offset.z)?;

        write.write_f32_be(self.max_speed.x)?;
        if *version >= JavaMinecraftVersion::V_26_3 {
            write.write_f32_be(self.max_speed.y)?;
            write.write_f32_be(self.max_speed.z)?;
            write.write_var_int(&VarInt(self.particle_count))?;
            return write.write_var_int(&VarInt(self.randomization as i32));
        }
        write.write_i32_be(self.particle_count)?;

        if *version >= JavaMinecraftVersion::V_1_20_5 {
            write.write_var_int(&self.particle_id)?;
        }
        write.write_slice(self.data)?;

        Ok(())
    }
}

impl<'a> ServerPacket<'a> for CParticle<'a> {
    fn read(bytebuf: &mut &'a [u8], version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        let modern = *version >= JavaMinecraftVersion::V_26_3;
        let mut data = &[][..];
        let (particle_id, important, force_spawn) = if modern {
            let id = bytebuf.get_var_int()?;
            data = read_options(id, bytebuf)?;
            let force_spawn = bytebuf.get_bool()?;
            let important = bytebuf.get_bool()?;
            (id, important, force_spawn)
        } else if *version <= JavaMinecraftVersion::V_1_7_6 {
            let name = bytebuf.get_str_bounded_borrowed(64)?;
            let id = particle_id_from_1_7_name(name);
            (VarInt(id), false, false)
        } else if *version < JavaMinecraftVersion::V_1_20_5 {
            let id = if *version >= JavaMinecraftVersion::V_1_19 {
                bytebuf.get_var_int()?
            } else {
                VarInt(bytebuf.get_i32_be()?)
            };
            let important = bytebuf.get_bool()?;
            (id, important, false)
        } else {
            let important = bytebuf.get_bool()?;
            let force_spawn = *version >= JavaMinecraftVersion::V_1_21_4 && bytebuf.get_bool()?;
            (VarInt(0), important, force_spawn)
        };

        let position = if *version >= JavaMinecraftVersion::V_1_15 {
            Vector3::new(
                bytebuf.get_f64_be()?,
                bytebuf.get_f64_be()?,
                bytebuf.get_f64_be()?,
            )
        } else {
            Vector3::new(
                f64::from(bytebuf.get_f32_be()?),
                f64::from(bytebuf.get_f32_be()?),
                f64::from(bytebuf.get_f32_be()?),
            )
        };

        let offset = Vector3::new(
            bytebuf.get_f32_be()?,
            bytebuf.get_f32_be()?,
            bytebuf.get_f32_be()?,
        );
        let speed = bytebuf.get_f32_be()?;
        let (max_speed, particle_count, randomization) = if modern {
            (
                Vector3::new(speed, bytebuf.get_f32_be()?, bytebuf.get_f32_be()?),
                bytebuf.get_var_int()?.0,
                ParticleRandomization::read(bytebuf)?,
            )
        } else {
            (
                Vector3::new(speed, speed, speed),
                bytebuf.get_i32_be()?,
                ParticleRandomization::Default,
            )
        };
        let particle_id = if !modern && *version >= JavaMinecraftVersion::V_1_20_5 {
            bytebuf.get_var_int()?
        } else {
            particle_id
        };
        if !modern {
            data = bytebuf.read_remaining_slice_borrowed(usize::MAX)?;
        }

        Ok(Self {
            force_spawn,
            important,
            position,
            offset,
            max_speed,
            randomization,
            particle_count,
            particle_id,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use pumpkin_data::particle::Particle;
    use pumpkin_util::{math::vector3::Vector3, version::JavaMinecraftVersion};

    use crate::{ClientPacket, VarInt};

    use super::CParticle;

    #[test]
    fn particle_trail_rejects_missing_options_before_writing() {
        let packet = CParticle::new(
            false,
            false,
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            1,
            VarInt(i32::from(Particle::Trail.to_id())),
            &[],
        );
        let mut bytes = Vec::new();
        assert!(
            packet
                .write_packet_data(&mut bytes, &JavaMinecraftVersion::V_26_4)
                .is_err()
        );
        assert!(bytes.is_empty());
    }

    #[test]
    fn particle_encoding_legacy_1_7_string() {
        use crate::ser::NetworkReadSliceExt;

        let packet = CParticle::new(
            false,
            false,
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(0.1, 0.2, 0.3),
            0.5,
            10,
            VarInt(Particle::ExplosionEmitter as i32),
            &[],
        );
        let mut bytes = Vec::new();
        packet
            .write_packet_data(&mut bytes, &JavaMinecraftVersion::V_1_7_6)
            .unwrap();

        let mut slice = bytes.as_slice();
        let name = slice.get_str_borrowed().unwrap();
        assert_eq!(name, "hugeexplosion");
    }

    #[test]
    fn particle_encoding_1_8_int_id() {
        use crate::ser::NetworkReadExt;

        let packet = CParticle::new(
            false,
            false,
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(0.1, 0.2, 0.3),
            0.5,
            10,
            VarInt(Particle::ExplosionEmitter as i32),
            &[],
        );
        let mut bytes = Vec::new();
        packet
            .write_packet_data(&mut bytes, &JavaMinecraftVersion::V_1_8)
            .unwrap();

        let mut slice = bytes.as_slice();
        let id = slice.get_i32_be().unwrap();
        assert_eq!(id, Particle::ExplosionEmitter as i32);
    }

    #[test]
    fn particle_encoding_1_19_varint_id() {
        let packet = CParticle::new(
            false,
            false,
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(0.1, 0.2, 0.3),
            0.5,
            10,
            VarInt(Particle::ExplosionEmitter as i32),
            &[],
        );
        let mut bytes = Vec::new();
        packet
            .write_packet_data(&mut bytes, &JavaMinecraftVersion::V_1_19)
            .unwrap();

        let mut cursor = Cursor::new(bytes);
        let id = VarInt::decode(&mut cursor).unwrap();
        assert_eq!(id, VarInt(Particle::ExplosionEmitter as i32));
    }

    #[test]
    fn force_spawn_follows_important_in_1_21_4() {
        use crate::ServerPacket;

        let packet = CParticle::new(
            true,
            false,
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::default(),
            0.5,
            10,
            VarInt(i32::from(Particle::ExplosionEmitter.to_id())),
            &[],
        );
        for (version, force_spawn) in [
            (JavaMinecraftVersion::V_1_21_2, false),
            (JavaMinecraftVersion::V_1_21_4, true),
        ] {
            let mut bytes = Vec::new();
            packet.write_packet_data(&mut bytes, &version).unwrap();
            if force_spawn {
                assert_eq!(&bytes[..2], &[0, 1]);
            }
            let mut input = bytes.as_slice();
            let decoded = CParticle::read(&mut input, &version).unwrap();
            assert_eq!(
                decoded,
                CParticle {
                    force_spawn,
                    ..packet.clone()
                }
            );
            assert!(input.is_empty());
        }
    }

    #[test]
    fn particle_item_preserves_varint_count_and_defaults_unknown_mode() {
        use crate::ServerPacket;
        // Java 26.4 ItemStackTemplate for 300 eggs with an empty component patch.
        let options = [0x94, 0x09, 0xac, 0x02, 0, 0];
        let packet = CParticle::new(
            true,
            false,
            Vector3::default(),
            Vector3::default(),
            0.0,
            1,
            VarInt(i32::from(Particle::Item.to_id())),
            &options,
        );
        let version = JavaMinecraftVersion::V_26_4;
        let mut bytes = Vec::new();
        packet.write_packet_data(&mut bytes, &version).unwrap();
        assert_eq!(&bytes[1 + options.len()..][..2], &[1, 0]);
        *bytes.last_mut().unwrap() = 33;
        assert_eq!(
            CParticle::read(&mut bytes.as_slice(), &version).unwrap(),
            packet
        );
    }

    #[test]
    fn particle_trail_matches_java_26_4() {
        use crate::ServerPacket;
        // ClientboundLevelParticlesPacket.STREAM_CODEC with a multi-byte duration and count.
        let bytes = [
            0x3c, 0x3f, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x40, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xfc, 0x78,
            0x12, 0x91, 0x01, 0x00, 0x00, 0xc0, 0x68, 0x68, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40,
            0x54, 0xa0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x57, 0x70, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x3e, 0x00, 0x00, 0x00, 0x3e, 0x80, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x00, 0x3f,
            0x40, 0x00, 0x00, 0xbf, 0xa0, 0x00, 0x00, 0x40, 0x20, 0x00, 0x00, 0xac, 0x02, 0x02,
        ];
        let version = JavaMinecraftVersion::V_26_4;
        let mut input = bytes.as_slice();
        let packet = CParticle::read(&mut input, &version).unwrap();
        assert!(input.is_empty());
        assert_eq!(packet.particle_id.0, i32::from(Particle::Trail.to_id()));
        assert_eq!(packet.position, Vector3::new(-195.25, 82.5, 93.75));
        assert_eq!(packet.max_speed, Vector3::new(0.75, -1.25, 2.5));
        assert_eq!(packet.particle_count, 300);
        assert_eq!(
            packet.randomization,
            super::ParticleRandomization::AlternativeWithSpeed
        );
        let mut encoded = Vec::new();
        packet.write_packet_data(&mut encoded, &version).unwrap();
        assert_eq!(encoded, bytes);
        for end in 0..bytes.len() {
            assert!(CParticle::read(&mut &bytes[..end], &version).is_err());
        }
    }
}
