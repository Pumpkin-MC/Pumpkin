use crate::serial::PacketWrite;

#[derive(Clone, PacketWrite)]
pub struct SkinAnimation {
    pub image_width: u32,
    pub image_height: u32,
    #[serial(max_items = u32::MAX)]
    pub image_data: Vec<u8>,
    #[serial(varint)]
    pub animation_type: u32,
    pub frames: f32,
    #[serial(varint)]
    pub expression_type: u32,
}
