use crate::{
    bedrock::types::{InventoryAction, MAX_INVENTORY_ACTIONS},
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
pub struct MismatchTransactionData {
    #[serial(max_items = MAX_INVENTORY_ACTIONS)]
    pub actions: Vec<InventoryAction>,
}
