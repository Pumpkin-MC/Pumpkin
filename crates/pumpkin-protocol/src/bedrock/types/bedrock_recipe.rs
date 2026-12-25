use crate::bedrock::types::{BedrockShapedRecipe, BedrockShapelessRecipe};

#[derive(Clone, Debug)]
pub enum BedrockRecipe {
    Shapeless(BedrockShapelessRecipe),
    Shaped(BedrockShapedRecipe),
}
