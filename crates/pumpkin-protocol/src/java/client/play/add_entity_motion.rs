use std::io::Write;

use pumpkin_data::packet::clientbound::play::ADD_ENTITY_MOTION;
use pumpkin_macros::java_packet;
use pumpkin_util::{math::vector3::Vector3, version::JavaMinecraftVersion};

use crate::{
    ClientPacket, VarInt, WritingError, codec::lp_vector_3d::LpVector3d, ser::NetworkWriteExt,
};

#[java_packet(ADD_ENTITY_MOTION)]
pub struct CAddEntityMotion {
    pub entity_id: VarInt,
    pub impulse: LpVector3d,
}

impl CAddEntityMotion {
    #[must_use]
    pub const fn new(entity_id: VarInt, impulse: Vector3<f64>) -> Self {
        Self {
            entity_id,
            impulse: LpVector3d(impulse),
        }
    }
}

impl ClientPacket for CAddEntityMotion {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        write.write_var_int(&self.entity_id)?;
        self.impulse.write(&mut write)
    }
}
