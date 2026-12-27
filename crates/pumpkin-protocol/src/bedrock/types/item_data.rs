use crate::serial::PacketWrite;

/// Registration data for a single item type in the network item registry.
#[derive(PacketWrite)]
pub struct ItemData {
    /// String identifier for the item (e.g. `minecraft:diamond_sword`).
    pub item_name: String,
    /// Numerical runtime ID of the item.
    pub item_id: i16,
    /// Whether the item uses data-driven components.
    pub is_component_based: bool,

    // TODO: ItemVersion enum
    /// Format version of the item schema.
    #[serial(varint)]
    pub item_version: i32,

    // Normally would be `Nbt`, but for simplicity elsewhere, this is preserialized (via `Nbt::write_bedrock`)
    /// Pre-serialized Bedrock NBT compound representing the item components.
    #[serial(no_prefix)]
    pub component_data: Vec<u8>,
}
