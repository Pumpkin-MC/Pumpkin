use crate::serial::PacketWrite;
use std::io::{Error, Write};

#[derive(Clone)]
pub struct PieceTintColor {
    pub piece_type: String,
    pub colors: [i32; 4],
}

impl PacketWrite for PieceTintColor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let login_name = self
            .piece_type
            .strip_prefix("persona_")
            .unwrap_or(&self.piece_type);
        match login_name {
            "hand" => "hands".write(writer)?,
            // The only wire name with an underscore.
            "high_pants" => login_name.write(writer)?,
            _ => login_name.replace('_', "").write(writer)?,
        }
        for color in self.colors {
            color.write(writer)?;
        }
        Ok(())
    }
}
