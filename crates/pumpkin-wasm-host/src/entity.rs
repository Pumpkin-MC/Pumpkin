use crate::pumpkin::plugin::entity_types;
use pumpkin_plugin_host::world::EntityTypeIndex;

impl From<entity_types::EntityType> for EntityTypeIndex {
    fn from(entity_type: entity_types::EntityType) -> Self {
        Self::from_wit_index(entity_type as u8)
    }
}

impl From<EntityTypeIndex> for entity_types::EntityType {
    fn from(entity_type: EntityTypeIndex) -> Self {
        // SAFETY: `EntityTypeIndex` is constructed from a valid `EntityType::ALL` index or WIT enum.
        unsafe { std::mem::transmute::<u8, Self>(entity_type.raw_index()) }
    }
}
