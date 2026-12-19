use crate::{
    bedrock::types::{BedrockShapedRecipe, BedrockShapelessRecipe},
    codec::var_int::VarInt,
    serial::PacketWrite,
};
use std::io::{Error, Write};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum BedrockRecipe {
    Shapeless(BedrockShapelessRecipe),
    Shaped(BedrockShapedRecipe),
}

impl PacketWrite for BedrockRecipe {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match self {
            Self::Shapeless(recipe) => {
                VarInt(0).write(writer)?; // type 0: Shapeless
                recipe.write(writer)?;
            }
            Self::Shaped(recipe) => {
                VarInt(1).write(writer)?; // type 1: Shaped
                recipe.write(writer)?;
            }
        }
        Ok(())
    }
}

pub(super) fn write_bedrock_uuid<W: Write>(uuid: Uuid, writer: &mut W) -> Result<(), Error> {
    let (msb, lsb) = uuid.as_u64_pair();
    writer.write_all(&msb.to_le_bytes())?;
    writer.write_all(&lsb.to_le_bytes())
}
