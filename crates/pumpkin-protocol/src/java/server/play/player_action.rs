use crate::{
    ServerPacket,
    ser::{NetworkReadExt, ReadingError},
};
use pumpkin_data::packet::serverbound::play::PLAYER_ACTION;
use pumpkin_macros::java_packet;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::VarInt;

#[java_packet(PLAYER_ACTION)]
pub struct SPlayerAction {
    pub status: VarInt,
    pub position: BlockPos,
    pub face: u8,
    pub sequence: VarInt,
}

impl<'a> ServerPacket<'a> for SPlayerAction {
    fn read(bytebuf: &mut &'a [u8], version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        let status = if version >= &JavaMinecraftVersion::V_1_9 {
            bytebuf.get_var_int()?
        } else {
            VarInt(i32::from(bytebuf.get_u8()?))
        };
        let status = status_from_version(status, *version);
        let position = bytebuf.get_block_pos(version)?;
        let face = bytebuf.get_u8()?;
        let sequence = if version >= &JavaMinecraftVersion::V_1_19 {
            bytebuf.get_var_int()?
        } else {
            VarInt(0)
        };

        Ok(Self {
            status,
            position,
            face,
            sequence,
        })
    }
}

impl crate::ClientPacket for SPlayerAction {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        use crate::ser::NetworkWriteExt;
        let status = status_to_version(self.status, *version);
        if version >= &JavaMinecraftVersion::V_1_9 {
            write.write_var_int(&status)?;
        } else {
            write.write_u8(status.0 as u8)?;
        }
        write.write_block_pos(&self.position, version)?;
        write.write_u8(self.face)?;
        if version >= &JavaMinecraftVersion::V_1_19 {
            write.write_var_int(&self.sequence)?;
        }
        Ok(())
    }
}

/// `ServerboundPlayerActionPacket.Action` in wire order. We keep the older numbering internally
/// and give newer actions the ids after it.
fn wire_order(version: JavaMinecraftVersion) -> &'static [Status] {
    const V26_4: &[Status] = &[
        Status::StartedDigging,
        Status::ChangeDestroyDirection,
        Status::CancelledDigging,
        Status::FinishedDigging,
        Status::DropItemStack,
        Status::DropItem,
        Status::ReleaseItemInUse,
        Status::CancelUseItem,
        Status::SwapItem,
        Status::SpearJab,
    ];
    const V26_3: &[Status] = &[
        Status::StartedDigging,
        Status::ChangeDestroyDirection,
        Status::CancelledDigging,
        Status::FinishedDigging,
        Status::DropItemStack,
        Status::DropItem,
        Status::ReleaseItemInUse,
        Status::SwapItem,
        Status::SpearJab,
    ];
    const OLDER: &[Status] = &[
        Status::StartedDigging,
        Status::CancelledDigging,
        Status::FinishedDigging,
        Status::DropItemStack,
        Status::DropItem,
        Status::ReleaseItemInUse,
        Status::SwapItem,
        Status::SpearJab,
    ];
    if version >= JavaMinecraftVersion::V_26_4 {
        V26_4
    } else if version >= JavaMinecraftVersion::V_26_3 {
        V26_3
    } else {
        OLDER
    }
}

/// An id the order doesn't know is passed on unchanged and rejected by `Status::try_from`.
fn status_from_version(status: VarInt, version: JavaMinecraftVersion) -> VarInt {
    usize::try_from(status.0)
        .ok()
        .and_then(|index| wire_order(version).get(index))
        .map_or(VarInt(i32::MAX), |status| VarInt(*status as i32))
}

fn status_to_version(status: VarInt, version: JavaMinecraftVersion) -> VarInt {
    wire_order(version)
        .iter()
        .position(|candidate| *candidate as i32 == status.0)
        .map_or(status, |index| VarInt(index as i32))
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[expect(clippy::doc_markdown)]
pub enum Status {
    /// Sent when the player starts digging a block. If the block was insta-mined or the player is in creative mode, the client will not send `Status` = `FinishedDigging``, and will assume the server completed the destruction. To detect this, it is necessary to calculate the block destruction speed server-side.
    StartedDigging = 0,
    /// Sent when the player lets go of the Mine Block key (default: left click). Face is always set to -Y.
    CancelledDigging,
    /// Sent when the client thinks it is finished.
    FinishedDigging,
    /// Triggered by using the Drop Item key (default: Q) with the modifier to drop the entire selected stack (default: Control or Command, depending on OS). Location is always set to 0/0/0, Face is always set to -Y. Sequence is always set to 0.
    DropItemStack,
    /// Triggered by using the Drop Item key (default: Q). Location is always set to 0/0/0, Face is always set to -Y. Sequence is always set to 0.
    DropItem,
    /// I didn't make that up
    /// Indicates that the currently held item should have its state updated such as eating food, pulling back bows, using buckets, etc. Location is always set to 0/0/0, Face is always set to -Y. Sequence is always set to 0.
    ReleaseItemInUse,
    /// Used to swap or assign an item to the second hand. Location is always set to 0/0/0, Face is always set to -Y. Sequence is always set to 0.
    SwapItem,
    /// Sent when a player is holding a spear and performs a jab attack.
    SpearJab,
    /// Sent since 26.3 when the player keeps mining but looks at another face of the block.
    ChangeDestroyDirection,
    /// Sent since 26.4 when the player stops using an item without releasing it.
    CancelUseItem,
}

pub struct InvalidStatus;

impl TryFrom<i32> for Status {
    type Error = InvalidStatus;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::StartedDigging),
            1 => Ok(Self::CancelledDigging),
            2 => Ok(Self::FinishedDigging),
            3 => Ok(Self::DropItemStack),
            4 => Ok(Self::DropItem),
            5 => Ok(Self::ReleaseItemInUse),
            6 => Ok(Self::SwapItem),
            7 => Ok(Self::SpearJab),
            8 => Ok(Self::ChangeDestroyDirection),
            9 => Ok(Self::CancelUseItem),
            _ => Err(InvalidStatus),
        }
    }
}
