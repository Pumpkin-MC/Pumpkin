use crate::{
    bedrock::{network_item::NetworkItemDescriptor, types::RecipeIngredient_Legacy},
    serial::PacketWrite,
};
use pumpkin_data::bedrock_recipe as generated;

#[derive(Debug, PacketWrite)]
pub struct SmithingTransformRecipePayload {
    pub recipe_id: String,
    pub template_ingredient: RecipeIngredient_Legacy,
    pub base_ingredient: RecipeIngredient_Legacy,
    pub addition_ingredient: RecipeIngredient_Legacy,
    #[serial(write_with = NetworkItemDescriptor::write_item_instance)]
    pub result: NetworkItemDescriptor,
    pub tag: String,
    #[serial(varint)]
    pub net_id: u32,
}

impl From<&generated::SmithingTransformRecipePayload> for SmithingTransformRecipePayload {
    fn from(value: &generated::SmithingTransformRecipePayload) -> Self {
        Self {
            recipe_id: value.recipe_id.to_owned(),
            template_ingredient: (&value.template_ingredient).into(),
            base_ingredient: (&value.base_ingredient).into(),
            addition_ingredient: (&value.addition_ingredient).into(),
            result: (&value.result).into(),
            tag: value.tag.to_owned(),
            net_id: value.net_id,
        }
    }
}
