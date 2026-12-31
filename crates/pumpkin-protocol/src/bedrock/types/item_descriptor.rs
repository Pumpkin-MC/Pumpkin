use crate::{
    bedrock::types::{ItemDescriptorType, MolangVersion},
    serial::{PacketRead, PacketWrite},
};
use pumpkin_data::bedrock_recipe as generated;

/// The anonymous type of the `Item Descriptor` of `RecipeIngredient` and `ItemStackRequestNetworkItemInstanceDescriptor`
///
/// Split for code hygiene.
///
/// The Bedrock protocol's inventory is still a mess.
/// This type captures the data represented by the newest version of this type present in the docs.
/// The official docs aren't good about showing these different serialization forms.
///
/// Endstone dump is better about this. This is the form inlined in
/// `ItemStackRequestCereal::RecipeIngredientData` and `ItemStackRequestCereal::NetworkItemInstanceDescriptorData`.
///
/// `Item Descriptor` field of:
/// - <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/recipe-ingredient/>
/// - <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/item-stack-request-network-item-instance-descriptor/>
#[derive(Clone, Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u32)]
#[serial(varint, redundant_tag = ItemDescriptorType)]
pub enum ItemDescriptor {
    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/empty-item-descriptor/>
    Empty,
    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/item-name-descriptor/>
    ItemName {
        #[serial(min_length = 1)]
        full_name: String,
        #[serial(varint, minimum = 0, maximum = 32767)]
        aux_value: i32,
    },
    Molang {
        #[serial(min_length = 1)]
        tag_expression: String,
        molang_version: MolangVersion,
    },
    ItemTag {
        #[serial(min_length = 1)]
        item_tag: String,
    },
}

impl From<&generated::ItemDescriptor> for ItemDescriptor {
    fn from(value: &generated::ItemDescriptor) -> Self {
        match value {
            generated::ItemDescriptor::Empty => Self::Empty,
            generated::ItemDescriptor::ItemName {
                full_name,
                aux_value,
            } => Self::ItemName {
                full_name: (*full_name).to_owned(),
                aux_value: *aux_value,
            },
            generated::ItemDescriptor::ItemTag { item_tag } => Self::ItemTag {
                item_tag: (*item_tag).to_owned(),
            },
        }
    }
}
