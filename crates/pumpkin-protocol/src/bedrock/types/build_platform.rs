use pumpkin_macros::PacketRead;

use crate::serial::PacketWrite;

/// Operating system or client platform identifier reported by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite, PacketRead)]
#[repr(i32)]
pub enum BuildPlatform {
    Unknown = -1,
    Google = 1,
    Ios = 2,
    Osx = 3,
    Amazon = 4,
    GearVr = 5,
    Uwp = 7,
    Win32 = 8,
    Dedicated = 9,
    TvOs = 10,
    Sony = 11,
    Nintendo = 12,
    Xbox = 13,
    WindowsPhone = 14,
    Linux = 15,
}
