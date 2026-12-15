use uuid::Uuid;

use crate::serial::PacketWrite;

#[derive(Clone, PacketWrite)]
pub struct PersonaPiece {
    pub piece_id: String,
    pub piece_type: i32,
    pub pack_id: Uuid,
    pub is_default: bool,
    pub product_id: String,
}
