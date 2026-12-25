use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct SignedAudioContent {
    #[serial(max_length = 32768)]
    pub compact_jwt: String,
}
