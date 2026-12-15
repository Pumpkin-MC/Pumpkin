use std::io::{Error, ErrorKind, Read};

use crate::{
    VarInt,
    bedrock::types::{InventoryAction, LegacySetItemSlot, PlayerUseItemTransactionData},
    codec::var_uint::VarUInt,
    serial::PacketRead,
};

#[derive(Debug)]
pub struct PlayerInventoryAction {
    pub legacy_request_id: VarInt,
    pub legacy_slots: Vec<LegacySetItemSlot>,
    pub actions: Vec<InventoryAction>,
    pub transaction: PlayerUseItemTransactionData,
}

impl PacketRead for PlayerInventoryAction {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let legacy_request_id = VarInt::read(buf)?;
        let mut legacy_slots = Vec::new();
        if bool::read(buf)? && legacy_request_id.0 < -1 && (legacy_request_id.0 & 1) == 0 {
            let slots_len = VarUInt::read(buf)?.0 as usize;
            if slots_len > 1024 {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "slots_len exceeds limit",
                ));
            }
            legacy_slots.reserve(slots_len.min(64));
            for _ in 0..slots_len {
                legacy_slots.push(LegacySetItemSlot::read(buf)?);
            }
        }
        let mut actions = Vec::new();
        let actions_len = VarUInt::read(buf)?.0 as usize;
        if actions_len > 1024 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "actions_len exceeds limit",
            ));
        }
        actions.reserve(actions_len.min(64));
        for _ in 0..actions_len {
            actions.push(InventoryAction::read(buf)?);
        }
        let transaction = PlayerUseItemTransactionData::read(buf)?;
        Ok(Self {
            legacy_request_id,
            legacy_slots,
            actions,
            transaction,
        })
    }
}
