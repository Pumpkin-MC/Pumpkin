use crate::serial::PacketRead;

/// Type of loading screen transition event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead)]
#[repr(i32)]
#[serial(varint)]
pub enum LoadingScreenPacketType {
    /// Client has started displaying a loading screen.
    StartLoadingScreen = 0,
    /// Client has dismissed the loading screen and resumed rendering.
    EndLoadingScreen = 1,
}
