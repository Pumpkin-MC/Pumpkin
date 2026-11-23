use pumpkin_util::{math::vector3::Vector3, version::JavaMinecraftVersion};

use crate::{
    VarInt,
    packet::MultiVersionJavaPacket,
    ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError},
};

/// Vanilla `VecDelta.Stepped` and `PositionPath.Stepped`: a 26.3 client takes each step's
/// ticks for its part of the move of `packet`. Without steps, and for older versions, it is
/// written as `packet` alone.
pub struct Stepped<P, S> {
    pub packet: P,
    /// The ticks of each step and where it goes: a delta from the step before for a relative
    /// move, a position for a full one. The last step ends where `packet` does.
    pub steps: Vec<(VarInt, S)>,
}

impl<P: MultiVersionJavaPacket, S> MultiVersionJavaPacket for Stepped<P, S> {
    fn to_id(version: JavaMinecraftVersion) -> i32 {
        P::to_id(version)
    }
}

/// Vanilla `ClientboundMoveEntityPacket.packProperties` and `VecDelta.write`: the on ground
/// flag and the step count, then `delta` when there are no steps, or else every step.
pub fn write_move_delta(
    write: &mut impl std::io::Write,
    on_ground: bool,
    delta: Vector3<i16>,
    steps: &[(VarInt, Vector3<i16>)],
) -> Result<(), WritingError> {
    write.write_var_int(&VarInt(i32::from(on_ground) | ((steps.len() as i32) << 1)))?;
    if steps.is_empty() {
        return write_delta(write, delta);
    }
    for (ticks, delta) in steps {
        write.write_var_int(ticks)?;
        write_delta(write, *delta)?;
    }
    Ok(())
}

fn write_delta(write: &mut impl std::io::Write, delta: Vector3<i16>) -> Result<(), WritingError> {
    write.write_i16_be(delta.x)?;
    write.write_i16_be(delta.y)?;
    write.write_i16_be(delta.z)
}

/// Vanilla `VecDelta.Stepped.MIN_BYTES_PER_STEP`: a var int of ticks and three shorts.
const MIN_BYTES_PER_STEP: usize = 7;

/// Reads the `steps` steps of a 26.3 stepped delta as one delta, the move a linear delta
/// carries.
pub fn read_steps(bytebuf: &mut &[u8], steps: usize) -> Result<Vector3<i16>, ReadingError> {
    // Vanilla `VecDelta.read` bounds the step count by what is left to read.
    if steps > bytebuf.len() / MIN_BYTES_PER_STEP {
        return Err(ReadingError::Message(format!(
            "{steps} delta steps do not fit the packet"
        )));
    }
    let mut delta = [0i64; 3];
    for _ in 0..steps {
        bytebuf.get_var_int()?;
        for axis in &mut delta {
            *axis += i64::from(bytebuf.get_i16_be()?);
        }
    }
    // Vanilla bounds each step, not the sum, which may pass a short on the way.
    let [Ok(x), Ok(y), Ok(z)] = delta.map(i16::try_from) else {
        return Err(ReadingError::Message(
            "delta steps that move further than one delta".to_string(),
        ));
    };
    Ok(Vector3::new(x, y, z))
}
