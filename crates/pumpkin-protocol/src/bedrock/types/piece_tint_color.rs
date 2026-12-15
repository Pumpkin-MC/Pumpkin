use crate::serial::PacketWrite;
use std::io::{Error, Write};

#[derive(Clone)]
pub struct PieceTintColor {
    pub piece_type: String,
    pub colors: [i32; 4],
}

impl PacketWrite for PieceTintColor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let piece_type = if self.piece_type == "persona_hand" {
            "hands"
        } else {
            self.piece_type
                .strip_prefix("persona_")
                .unwrap_or(&self.piece_type)
        };
        piece_type.write(writer)?;
        for color in self.colors {
            color.write(writer)?;
        }
        Ok(())
    }
}
