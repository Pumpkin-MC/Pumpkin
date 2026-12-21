use std::io::{Error, Read};

use crate::serial::PacketRead;

/// Typed value payload for an ability toggle request.
#[derive(Clone, Debug)]
pub enum AbilityValue {
    Unset,
    /// Boolean flag value (e.g. enabling or disabling flight).
    Bool(bool),
    /// Floating point value (e.g. fly speed modification).
    Float(f32),
}

impl PacketRead for AbilityValue {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let val_type = u8::read(buf)?;
        let bool_val = bool::read(buf)?;
        let float_val = f32::read(buf)?;
        match val_type {
            0 => Ok(Self::Unset),
            1 => Ok(Self::Bool(bool_val)),
            2 => Ok(Self::Float(float_val)),
            _ => Err(Error::new(
                std::io::ErrorKind::InvalidData,
                format!("Invalid ability value type: {val_type}"),
            )),
        }
    }
}
