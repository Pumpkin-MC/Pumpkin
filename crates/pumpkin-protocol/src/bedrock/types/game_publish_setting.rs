use crate::serial::PacketWrite;

#[derive(Clone, Copy, PacketWrite)]
#[repr(i32)]
#[serial(varint)]
pub enum GamePublishSetting {
    NoMultiPlay = 0,
    InviteOnly = 1,
    FriendsOnly = 2,
    FriendsOfFriends = 3,
    Public = 4,
}
