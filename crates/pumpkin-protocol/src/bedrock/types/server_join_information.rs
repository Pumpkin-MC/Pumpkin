use crate::{
    bedrock::types::{GatheringJoinInfo, ManagedChatJoinInfo, PresenceInfo, StoreEntryPointInfo},
    serial::PacketWrite,
};

#[derive(PacketWrite)]
pub struct ServerJoinInformation {
    gathering: Option<GatheringJoinInfo>,
    store_entry_point: Option<StoreEntryPointInfo>,
    presence: Option<PresenceInfo>,
    managed_chat: Option<ManagedChatJoinInfo>,
}
