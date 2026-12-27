use crate::{
    bedrock::types::{
        ItemStackRequestSlotInfo, RecipeIngredientData, StackRequestItem,
        legacy_set_item_slot::MAX_COLLECTION_LENGTH,
    },
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
#[repr(u32)]
#[serial(varint)]
pub enum ItemStackRequestAction {
    Take {
        action_type: u8,
        count: u8,
        source: ItemStackRequestSlotInfo,
        destination: ItemStackRequestSlotInfo,
    } = 0,
    Place {
        action_type: u8,
        count: u8,
        source: ItemStackRequestSlotInfo,
        destination: ItemStackRequestSlotInfo,
    } = 1,
    Swap {
        action_type: u8,
        slot1: ItemStackRequestSlotInfo,
        slot2: ItemStackRequestSlotInfo,
    } = 2,
    Drop {
        action_type: u8,
        count: u8,
        source: ItemStackRequestSlotInfo,
        randomly: bool,
    } = 3,
    Destroy {
        action_type: u8,
        count: u8,
        source: ItemStackRequestSlotInfo,
    } = 4,
    Consume {
        action_type: u8,
        count: u8,
        source: ItemStackRequestSlotInfo,
    } = 5,
    Create {
        action_type: u8,
        result_index: u8,
    } = 6,
    LabTableCombine {
        action_type: u8,
    } = 7,
    BeaconPayment {
        action_type: u8,
        #[serial(varint)]
        primary_effect_id: i32,
        #[serial(varint)]
        secondary_effect_id: i32,
    } = 8,
    MineBlock {
        action_type: u8,
        #[serial(varint)]
        hotbar_slot: i32,
        #[serial(varint)]
        predicted_durability: i32,
        stack_id: i32,
    } = 9,
    CraftRecipe {
        action_type: u8,
        #[serial(varint)]
        recipe_id: u32,
        repetitions: u8,
    } = 10,
    CraftRecipeAuto {
        action_type: u8,
        #[serial(varint)]
        recipe_id: u32,
        repetitions: u8,
        #[serial(max_items = MAX_COLLECTION_LENGTH)]
        ingredients: Vec<RecipeIngredientData>,
    } = 11,
    CraftCreative {
        action_type: u8,
        #[serial(varint)]
        creative_item_id: u32,
        repetitions: u8,
    } = 12,
    Optional {
        action_type: u8,
        #[serial(varint)]
        recipe_id: u32,
        filter_string_index: i32,
    } = 13,
    Grindstone {
        action_type: u8,
        recipe_id: i32,
        repetitions: u8,
        #[serial(varint)]
        repair_cost: i32,
    } = 14,
    Loom {
        action_type: u8,
        pattern_id: String,
        repetitions: u8,
    } = 15,
    CraftDiscPress {
        action_type: u8,
        #[serial(max_length = 256)]
        track_sound_event_id: String,
        repetitions: u8,
    } = 16,
    CraftNonImplemented {
        action_type: u8,
    } = 17,
    CraftResultsDeprecated {
        action_type: u8,
        #[serial(min_items = 1, max_items = MAX_COLLECTION_LENGTH)]
        result_items: Vec<StackRequestItem>,
        times_crafted: u8,
    } = 18,
}
