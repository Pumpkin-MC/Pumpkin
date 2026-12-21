use crate::bedrock::types::{BedrockShapedRecipe, BedrockShapelessRecipe};
use std::io::{Error, Write};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum BedrockRecipe {
    Shapeless(BedrockShapelessRecipe),
    Shaped(BedrockShapedRecipe),
}

pub(super) fn write_bedrock_uuid<W: Write>(uuid: &Uuid, writer: &mut W) -> Result<(), Error> {
    let (msb, lsb) = uuid.as_u64_pair();
    writer.write_all(&msb.to_le_bytes())?;
    writer.write_all(&lsb.to_le_bytes())
}
