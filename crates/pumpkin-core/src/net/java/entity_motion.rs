use pumpkin_data::packet::clientbound::play;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_util::version::JavaMinecraftVersion;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MotionKind {
    Absolute,
    RelativePosition,
    RelativePositionAndRotation,
    Rotation,
    MinecartTrack,
    Velocity,
    HeadYaw,
}

impl MotionKind {
    pub(super) const fn uses_relative_position(self) -> bool {
        matches!(
            self,
            Self::RelativePosition | Self::RelativePositionAndRotation
        )
    }

    pub(super) const fn writes_position(self) -> bool {
        self.uses_relative_position() || matches!(self, Self::Absolute | Self::MinecartTrack)
    }

    const fn writes_body_rotation(self) -> bool {
        matches!(
            self,
            Self::Absolute
                | Self::RelativePositionAndRotation
                | Self::Rotation
                | Self::MinecartTrack
        )
    }

    fn overlaps(self, other: Self) -> bool {
        self == other
            || (self.writes_position() && other.writes_position())
            || (self.writes_body_rotation() && other.writes_body_rotation())
    }
}

pub(super) struct MotionFrame<'a> {
    pub(super) kind: MotionKind,
    body: &'a [u8],
    is_teleport: bool,
}

impl MotionFrame<'_> {
    pub(super) fn overlaps(&self, expected: MotionKind, version: JavaMinecraftVersion) -> bool {
        self.kind.overlaps(expected)
            || (expected == MotionKind::Velocity
                && (self.kind == MotionKind::MinecartTrack
                    || (self.kind == MotionKind::Absolute
                        && version >= JavaMinecraftVersion::V_1_21_2
                        && (self.is_teleport || version < JavaMinecraftVersion::V_26_3))))
            || (version >= JavaMinecraftVersion::V_26_4
                && !self.is_teleport
                && matches!(
                    (expected, self.kind),
                    (MotionKind::Absolute, MotionKind::HeadYaw)
                        | (MotionKind::HeadYaw, MotionKind::Absolute)
                ))
    }

    /// A translated frame acknowledges repair only if it represents the encoded correction.
    pub(super) fn verifies(
        &self,
        version: JavaMinecraftVersion,
        kind: MotionKind,
        expected_body: &[u8],
    ) -> bool {
        const VELOCITY_BYTES: usize = size_of::<[f64; 3]>();
        const ANGLES_AND_GROUND_BYTES: usize = size_of::<[f32; 2]>() + 1;

        if self.kind != kind {
            return false;
        }
        if kind != MotionKind::Absolute
            || !(JavaMinecraftVersion::V_1_21_2..JavaMinecraftVersion::V_26_3).contains(&version)
        {
            return self.body == expected_body;
        }

        // The absolute sync changed from position and velocity to a position path
        // in 26.3. Translators can supply an older format's velocity independently.
        let Some(position_end) = expected_body
            .len()
            .checked_sub(VELOCITY_BYTES + ANGLES_AND_GROUND_BYTES)
        else {
            return false;
        };
        let (position, expected_tail) = expected_body.split_at(position_end);
        let Some(outgoing_angles_and_ground) = self
            .body
            .strip_prefix(position)
            .and_then(|tail| tail.get(VELOCITY_BYTES..))
        else {
            return false;
        };
        let expected_angles_and_ground = &expected_tail[VELOCITY_BYTES..];
        if self.is_teleport {
            // TeleportEntity also contains relative flags. An absolute repair
            // requires those flags to be zero.
            let (angles, ground) = expected_angles_and_ground.split_at(size_of::<[f32; 2]>());
            return outgoing_angles_and_ground
                .strip_prefix(angles)
                .and_then(|tail| tail.strip_prefix(&[0; 4]))
                == Some(ground);
        }
        outgoing_angles_and_ground == expected_angles_and_ground
    }
}

pub(super) fn motion_frame_for_actor(
    mut payload: &[u8],
    version: JavaMinecraftVersion,
    entity_id: i32,
) -> Option<MotionFrame<'_>> {
    let packet_id = payload.get_var_int().ok()?.0;
    if packet_id < 0 {
        return None;
    }
    let index = motion_ids(version)?
        .iter()
        .position(|&id| packet_id == id)?;
    let kind = match index {
        0 | 1 => MotionKind::Absolute,
        2 => MotionKind::RelativePosition,
        3 => MotionKind::RelativePositionAndRotation,
        4 => MotionKind::Rotation,
        5 => MotionKind::MinecartTrack,
        6 => MotionKind::Velocity,
        7 => MotionKind::HeadYaw,
        _ => return None,
    };
    let body = payload;
    let actor = if version < JavaMinecraftVersion::V_1_8 {
        payload.get_i32_be().ok()?
    } else {
        payload.get_var_int().ok()?.0
    };
    (actor == entity_id).then_some(MotionFrame {
        kind,
        body,
        is_teleport: index == 0,
    })
}

const fn motion_ids(version: JavaMinecraftVersion) -> Option<[i32; 8]> {
    use JavaMinecraftVersion as V;

    // Legacy clientbound play registrations from the protocol schemas, ordered
    // by teleport, position sync, relative step, relative step with rotation,
    // rotation, minecart track, velocity, and head yaw.
    Some(match version {
        V::V_1_7_2 | V::V_1_7_6 | V::V_1_8 => [0x18, -1, 0x15, 0x17, 0x16, -1, 0x12, 0x19],
        V::V_1_9 | V::V_1_9_1 | V::V_1_9_2 => [0x4a, -1, 0x25, 0x26, 0x27, -1, 0x3b, 0x34],
        V::V_1_9_3 | V::V_1_10 | V::V_1_11 | V::V_1_11_1 => {
            [0x49, -1, 0x25, 0x26, 0x27, -1, 0x3b, 0x34]
        }
        V::V_1_12 => [0x4b, -1, 0x26, 0x27, 0x28, -1, 0x3d, 0x35],
        V::V_1_12_1 | V::V_1_12_2 => [0x4c, -1, 0x26, 0x27, 0x28, -1, 0x3e, 0x36],
        V::V_1_13 | V::V_1_13_1 | V::V_1_13_2 => [0x50, -1, 0x28, 0x29, 0x2a, -1, 0x41, 0x39],
        V::V_1_14 | V::V_1_14_1 | V::V_1_14_2 | V::V_1_14_3 | V::V_1_14_4 => {
            [0x56, -1, 0x28, 0x29, 0x2a, -1, 0x45, 0x3b]
        }
        V::V_1_15 | V::V_1_15_1 | V::V_1_15_2 => [0x57, -1, 0x29, 0x2a, 0x2b, -1, 0x46, 0x3c],
        V::V_1_16 | V::V_1_16_1 => [0x56, -1, 0x28, 0x29, 0x2a, -1, 0x46, 0x3b],
        V::V_1_16_2 | V::V_1_16_3 | V::V_1_16_4 => [0x56, -1, 0x27, 0x28, 0x29, -1, 0x46, 0x3a],
        V::V_1_17 | V::V_1_17_1 => [0x61, -1, 0x29, 0x2a, 0x2b, -1, 0x4f, 0x3e],
        V::V_1_18 | V::V_1_18_2 => [0x62, -1, 0x29, 0x2a, 0x2b, -1, 0x4f, 0x3e],
        V::V_1_19 => [0x63, -1, 0x26, 0x27, 0x28, -1, 0x4f, 0x3c],
        V::V_1_19_1 => [0x66, -1, 0x28, 0x29, 0x2a, -1, 0x52, 0x3f],
        V::V_1_19_3 => [0x64, -1, 0x27, 0x28, 0x29, -1, 0x50, 0x3e],
        V::V_1_19_4 | V::V_1_20 => [0x68, -1, 0x2b, 0x2c, 0x2d, -1, 0x54, 0x42],
        V::V_1_20_2 => [0x6b, -1, 0x2c, 0x2d, 0x2e, -1, 0x56, 0x44],
        V::V_1_20_3 => [0x6d, -1, 0x2c, 0x2d, 0x2e, -1, 0x58, 0x46],
        V::V_1_20_5 | V::V_1_21 => [0x70, -1, 0x2e, 0x2f, 0x30, -1, 0x5a, 0x48],
        V::V_1_21_2 | V::V_1_21_4 => [0x77, 0x20, 0x2f, 0x30, 0x32, 0x31, 0x5f, 0x4d],
        V::V_1_21_5 | V::V_1_21_6 | V::V_1_21_7 => [0x76, 0x1f, 0x2e, 0x2f, 0x31, 0x30, 0x5e, 0x4c],
        V::V_1_21_9 | V::V_1_21_11 => [0x7b, 0x23, 0x33, 0x34, 0x36, 0x35, 0x63, 0x51],
        V::V_26_1 | V::V_26_2 => [0x7d, 0x23, 0x35, 0x36, 0x38, 0x37, 0x65, 0x53],
        V::V_26_3 => [0x80, 0x23, 0x36, 0x37, 0x39, 0x38, 0x67, 0x55],
        V::V_26_4 | V::V_26_4_1 => [
            play::TELEPORT_ENTITY.0,
            play::ENTITY_POSITION_SYNC.0,
            play::MOVE_ENTITY_POS.0,
            play::MOVE_ENTITY_POS_ROT.0,
            play::MOVE_ENTITY_ROT.0,
            play::MOVE_MINECART_ALONG_TRACK.0,
            play::SET_ENTITY_MOTION.0,
            play::ROTATE_HEAD.0,
        ],
        V::Unknown => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use JavaMinecraftVersion as V;

    fn matches_entity_motion(payload: &[u8], version: V, actor: i32) -> bool {
        motion_frame_for_actor(payload, version, actor).is_some()
    }

    fn verifies_translated_motion(
        outgoing: &[u8],
        version: V,
        actor: i32,
        native: &[u8],
        expected_body: &[u8],
    ) -> bool {
        motion_frame_for_actor(native, pumpkin_data::packet::CURRENT_MC_VERSION, actor)
            .zip(motion_frame_for_actor(outgoing, version, actor))
            .is_some_and(|(source, outgoing)| {
                outgoing.verifies(version, source.kind, expected_body)
            })
    }

    #[test]
    fn velocity_repair_is_invalidated_by_later_velocity_fields() {
        let overlaps = |kind, is_teleport, version| {
            super::MotionFrame {
                kind,
                is_teleport,
                body: &[],
            }
            .overlaps(super::MotionKind::Velocity, version)
        };
        assert!(overlaps(
            super::MotionKind::MinecartTrack,
            false,
            V::V_1_21_2
        ));
        for teleport in [false, true] {
            assert!(overlaps(super::MotionKind::Absolute, teleport, V::V_1_21_2));
        }
        assert!(!overlaps(super::MotionKind::Absolute, true, V::V_1_21));
        assert!(overlaps(super::MotionKind::Absolute, true, V::V_26_3));
        assert!(!overlaps(super::MotionKind::Absolute, false, V::V_26_3));
        assert!(!overlaps(super::MotionKind::Rotation, false, V::V_26_4));
    }

    #[test]
    fn legacy_motion_actor_uses_the_negotiated_id_width() {
        let actor = 0x0001_0203;
        let old_teleport = [0x18, 0x00, 0x01, 0x02, 0x03];
        let varint_teleport = [0x18, 0x83, 0x84, 0x04];
        let translated_teleport = [0x6b, 0x83, 0x84, 0x04];
        assert!(matches_entity_motion(&old_teleport, V::V_1_7_6, actor));
        assert!(matches_entity_motion(&varint_teleport, V::V_1_8, actor));
        assert!(matches_entity_motion(
            &translated_teleport,
            V::V_1_20_2,
            actor
        ));
        assert!(!matches_entity_motion(&varint_teleport, V::V_1_7_6, actor));
        assert!(!matches_entity_motion(
            &translated_teleport,
            V::V_1_20_2,
            actor + 1
        ));
        assert!(!matches_entity_motion(
            &translated_teleport,
            V::Unknown,
            actor
        ));
    }

    #[test]
    fn legacy_repair_requires_the_correct_kind_and_values() {
        // Protocol 764 uses ROTATE_HEAD 0x44 and SET_ENTITY_MOTION 0x56.
        let native_head = [play::ROTATE_HEAD.0 as u8, 7, 64];
        let expected = [7, 64];
        assert!(verifies_translated_motion(
            &[0x44, 7, 64],
            V::V_1_20_2,
            7,
            &native_head,
            &expected
        ));
        assert!(!verifies_translated_motion(
            &[0x44, 7, 0],
            V::V_1_20_2,
            7,
            &native_head,
            &expected
        ));
        assert!(!verifies_translated_motion(
            &[0x56, 7, 64],
            V::V_1_20_2,
            7,
            &native_head,
            &expected
        ));
    }

    #[test]
    fn a_relative_legacy_teleport_cannot_acknowledge_an_absolute_repair() {
        // The 1.21.4 absolute position sync frame has six doubles, two floats,
        // and on-ground. Its teleport counterpart inserts four relative flag bytes.
        let native_position = [play::ENTITY_POSITION_SYNC.0 as u8, 7];
        let mut absolute = [0; 58];
        absolute[0] = 7;
        absolute[57] = 1;
        let mut alternate = vec![0x77];
        alternate.extend_from_slice(&absolute[..57]);
        alternate.extend_from_slice(&[0, 0, 0, 0, 1]);
        assert!(verifies_translated_motion(
            &alternate,
            V::V_1_21_4,
            7,
            &native_position,
            &absolute
        ));
        // The 26.3 input carries no velocity. A translator can fill
        // the missing field while preserving the absolute correction.
        alternate[26..34].copy_from_slice(&0.5f64.to_be_bytes());
        assert!(verifies_translated_motion(
            &alternate,
            V::V_1_21_4,
            7,
            &native_position,
            &absolute
        ));
        alternate[2] ^= 1;
        assert!(!verifies_translated_motion(
            &alternate,
            V::V_1_21_4,
            7,
            &native_position,
            &absolute
        ));
        alternate[2] ^= 1;
        alternate[61] = 1;
        assert!(!verifies_translated_motion(
            &alternate,
            V::V_1_21_4,
            7,
            &native_position,
            &absolute
        ));
    }
}
