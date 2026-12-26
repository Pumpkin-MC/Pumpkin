use pumpkin_macros::{Event, cancellable};

/// An event that occurs when a villager acquires a new trade.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct VillagerAcquireTradeEvent {
    /// The ID of the villager entity.
    pub entity_id: i32,

    /// The trade recipe index.
    #[event(writable)]
    pub recipe_index: i32,
}
