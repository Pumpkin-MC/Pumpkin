use crate::{bedrock::types::RecipeIngredient_Legacy, serial::PacketWrite};
use pumpkin_data::bedrock_recipe as generated;

#[derive(Debug, PacketWrite)]
pub struct SmithingTrimRecipePayload {
    pub recipe_id: String,
    pub template_ingredient: RecipeIngredient_Legacy,
    pub base_ingredient: RecipeIngredient_Legacy,
    pub addition_ingredient: RecipeIngredient_Legacy,
    pub tag: String,
    #[serial(varint)]
    pub net_id: u32,
}

impl From<&generated::SmithingTrimRecipePayload> for SmithingTrimRecipePayload {
    fn from(value: &generated::SmithingTrimRecipePayload) -> Self {
        Self {
            recipe_id: value.recipe_id.to_owned(),
            template_ingredient: (&value.template_ingredient).into(),
            base_ingredient: (&value.base_ingredient).into(),
            addition_ingredient: (&value.addition_ingredient).into(),
            tag: value.tag.to_owned(),
            net_id: value.net_id,
        }
    }
}
