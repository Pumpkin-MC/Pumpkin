use crate::{
    bedrock::types::ItemDescriptor,
    serial::{PacketRead, PacketWrite},
};
use pumpkin_data::bedrock_recipe as generated;

const ANY_AUX_VALUE: i32 = 32767;

#[derive(Clone, Debug, PacketRead, PartialEq, Eq)]
pub struct RecipeIngredient {
    pub descriptor: ItemDescriptor,
    #[serial(minimum = 1, maximum = 65535)]
    pub stack_size: u16,
}

#[expect(non_camel_case_types)]
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct RecipeIngredient_Legacy {
    descriptor: Vec<RecipeIngredientDescriptorEntry>,
    #[serial(varint, minimum = 0, maximum = 32767)]
    aux_value: i32,
    #[serial(varint, minimum = 0, maximum = 64)]
    stack_size: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
struct RecipeIngredientDescriptorEntry {
    key: String,
    value: String,
}

impl From<RecipeIngredient> for RecipeIngredient_Legacy {
    fn from(value: RecipeIngredient) -> Self {
        let (descriptor, aux_value) = match value.descriptor {
            ItemDescriptor::Empty => (Vec::new(), ANY_AUX_VALUE),
            ItemDescriptor::ItemName {
                full_name,
                aux_value,
            } => (
                vec![RecipeIngredientDescriptorEntry {
                    key: "name".into(),
                    value: full_name,
                }],
                aux_value,
            ),
            ItemDescriptor::Molang { tag_expression, .. } => (
                // molang version is ignored
                vec![RecipeIngredientDescriptorEntry {
                    key: "tags".into(), // unintuitive, but was proven by Sandertv/gophertunnel#538
                    value: tag_expression,
                }],
                ANY_AUX_VALUE,
            ),
            ItemDescriptor::ItemTag { item_tag } => (
                // molang version is ignored
                vec![RecipeIngredientDescriptorEntry {
                    key: "item_tag".into(),
                    value: item_tag,
                }],
                ANY_AUX_VALUE,
            ),
        };

        Self {
            descriptor,
            aux_value,
            stack_size: value.stack_size as i32,
        }
    }
}

impl From<&generated::RecipeIngredient> for RecipeIngredient {
    fn from(value: &generated::RecipeIngredient) -> Self {
        Self {
            descriptor: (&value.descriptor).into(),
            stack_size: value.stack_size,
        }
    }
}

impl From<&generated::RecipeIngredient> for RecipeIngredient_Legacy {
    fn from(value: &generated::RecipeIngredient) -> Self {
        RecipeIngredient::from(value).into()
    }
}
