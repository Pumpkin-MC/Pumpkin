use std::{
    borrow::Cow,
    io::{Error, Write},
};

use crate::{
    bedrock::network_item::FullContainerName,
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite, read_str_slice},
};
use pumpkin_macros::packet;

/// Slot update information resulting from an approved item stack request.
#[derive(Debug, Clone)]
pub struct ItemStackResponseSlotInfo {
    /// Slot index requested by the client.
    pub requested_slot: u8,
    /// Destination slot index allocated by the server.
    pub slot: u8,
    /// Item count in the slot.
    pub amount: u8,
    /// Unique network stack ID assigned to the slot's item stack.
    pub item_stack_net_id: VarInt,
    /// Custom display name assigned to the item.
    pub custom_name: String,
    /// Filtered custom display name.
    pub filtered_custom_name: String,
    /// Durability correction delta.
    pub durability_correction: VarInt,
}

impl PacketWrite for ItemStackResponseSlotInfo {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if !(-32768..=32767).contains(&self.durability_correction.0) {
            return Err(Error::new(
                std::io::ErrorKind::InvalidInput,
                "durability correction must fit in an i16",
            ));
        }
        self.requested_slot.write(writer)?;
        self.slot.write(writer)?;
        self.amount.write(writer)?;
        (self.item_stack_net_id.0 > 0).write(writer)?;
        if self.item_stack_net_id.0 > 0 {
            self.item_stack_net_id.write(writer)?;
        }
        self.custom_name.write(writer)?;
        // The Rust response uses an empty string to represent an omitted redaction.
        let has_filtered_name = !self.filtered_custom_name.is_empty();
        has_filtered_name.write(writer)?;
        if has_filtered_name {
            self.filtered_custom_name.write(writer)?;
        }
        self.durability_correction.write(writer)
    }
}

#[derive(PacketWrite, Debug, Clone)]
pub struct ItemStackResponseContainerInfo {
    pub full_container_name: FullContainerName,
    pub slots: Vec<ItemStackResponseSlotInfo>,
}

/// Status result and slot updates for an individual item stack request.
#[derive(Debug, Clone)]
pub struct ItemStackResponseInfo {
    // TODO: proper enum
    /// Status code of the response (`0` = Success, `1` = Error).
    pub result: u8, // 0 = SUCCESS, 1 = ERROR
    /// Request ID matching the client's `ItemStackRequest`.
    pub client_request_id: VarInt,
    /// Container slot updates applied as a consequence of the request.
    pub containers: Vec<ItemStackResponseContainerInfo>,
}

impl PacketWrite for ItemStackResponseInfo {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.result.write(writer)?;
        self.client_request_id.write(writer)?;
        // The optional is determined by the result, even for a status-only success.
        let success = self.result == 0;
        success.write(writer)?;
        if success {
            VarUInt(self.containers.len() as u32).write(writer)?;
            for info in &self.containers {
                info.write(writer)?;
            }
        }
        Ok(())
    }
}

/// Sent by the server to approve or reject item stack requests and sync modified slots.
#[derive(Debug, Clone)]
#[packet(148)]
pub struct CItemStackResponse {
    /// List of response statuses corresponding to client requests.
    pub responses: Vec<ItemStackResponseInfo>,
}

const MAX_RESPONSES: u32 = 4096;

impl CItemStackResponse {
    /// Keeps selected translated responses and preserves their original wire bytes.
    /// The predicate receives the request ID, status, and whether it carries container data.
    ///
    /// # Errors
    /// Returns an error if the translated payload cannot be decoded for the recipient.
    pub fn retain_responses(
        mut input: &[u8],
        protocol: u32,
        mut keep: impl FnMut(VarInt, u8, bool) -> bool,
    ) -> Result<Option<Cow<'_, [u8]>>, Error> {
        let payload = input;
        let count = VarUInt::read(&mut input)?.0;
        if count > MAX_RESPONSES {
            return Err(Error::other("Too many item stack responses"));
        }
        let mut spans = Vec::new();
        let mut kept_span = input;
        let mut kept = 0;
        for _ in 0..count {
            let start = input;
            let status = u8::read(&mut input)?;
            let request = VarInt::read(&mut input)?;
            let has_containers = if protocol < 2168 {
                status == 0
            } else {
                read_response_presence(&mut input, protocol)?
            };
            let carries_containers =
                has_containers && skip_response_containers(&mut input, protocol)?;
            if keep(request, status, carries_containers) {
                kept += 1;
            } else {
                let preceding = &kept_span[..kept_span.len() - start.len()];
                if !preceding.is_empty() {
                    spans.push(preceding);
                }
                kept_span = input;
            }
        }
        if !input.is_empty() {
            return Err(Error::other("Unexpected data after item stack responses"));
        }
        if kept == count {
            return Ok(Some(Cow::Borrowed(payload)));
        }
        if kept == 0 {
            return Ok(None);
        }
        let mut projected = Vec::with_capacity(payload.len());
        VarUInt(kept).write(&mut projected)?;
        for span in spans {
            projected.extend_from_slice(span);
        }
        projected.extend_from_slice(kept_span);
        Ok(Some(Cow::Owned(projected)))
    }
}

fn read_response_presence(input: &mut &[u8], protocol: u32) -> Result<bool, Error> {
    // The 1.26.40 and 1.26.45 formats wrap the optional list and stack ID twice.
    let present = bool::read(input)?;
    if present && (2168..2193).contains(&protocol) {
        return bool::read(input);
    }
    Ok(present)
}

fn skip_response_containers(input: &mut &[u8], protocol: u32) -> Result<bool, Error> {
    let containers = VarUInt::read(input)?.0;
    for _ in 0..containers {
        u8::read(input)?;
        // 1.21.20 sent the dynamic ID unconditionally for this container name.
        if (712..729).contains(&protocol) || (protocol >= 729 && bool::read(input)?) {
            u32::read(input)?;
        }
        let slots = VarUInt::read(input)?.0;
        for _ in 0..slots {
            <[u8; 3]>::read(input)?;
            if protocol < 2168 || read_response_presence(input, protocol)? {
                VarInt::read(input)?;
            }
            read_str_slice(input)?;
            if (766..2168).contains(&protocol) || (protocol >= 2168 && bool::read(input)?) {
                read_str_slice(input)?;
            }
            VarInt::read(input)?;
        }
    }
    Ok(containers != 0)
}

impl PacketWrite for CItemStackResponse {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if self.responses.len() > MAX_RESPONSES as usize {
            return Err(Error::new(
                std::io::ErrorKind::InvalidInput,
                "item stack response count exceeds 4096",
            ));
        }
        VarUInt(self.responses.len() as u32).write(writer)?;
        for response in &self.responses {
            response.write(writer)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::network_item::ContainerName;

    #[test]
    fn response_writer_preserves_empty_success_before_failure() -> Result<(), Error> {
        let response = CItemStackResponse {
            responses: vec![
                ItemStackResponseInfo {
                    result: 0,
                    client_request_id: VarInt(-1),
                    containers: Vec::new(),
                },
                ItemStackResponseInfo {
                    result: 1,
                    client_request_id: VarInt(-2),
                    containers: Vec::new(),
                },
            ],
        };
        let mut payload = Vec::new();
        response.write(&mut payload)?;
        assert_eq!(payload, [2, 0, 1, 1, 0, 1, 3, 0]);
        let projected =
            CItemStackResponse::retain_responses(&payload, 2259, |id, status, has_containers| {
                id.0 == -1 && status == 0 && !has_containers
            })?;
        assert_eq!(projected.as_deref(), Some([1, 0, 1, 1, 0].as_slice()));
        Ok(())
    }

    #[test]
    fn response_writer_encodes_absent_and_populated_filtered_names() -> Result<(), Error> {
        let success = |filtered: &str| ItemStackResponseInfo {
            result: 0,
            client_request_id: VarInt(-2),
            containers: vec![ItemStackResponseContainerInfo {
                full_container_name: FullContainerName {
                    container_name: ContainerName::Inventory,
                    dynamic_id: None,
                },
                slots: vec![ItemStackResponseSlotInfo {
                    requested_slot: 5,
                    slot: 5,
                    amount: 2,
                    item_stack_net_id: VarInt(19),
                    custom_name: "A".into(),
                    filtered_custom_name: filtered.into(),
                    durability_correction: VarInt(0),
                }],
            }],
        };
        let prefix = [1, 0, 3, 1, 1, 29, 0, 1, 5, 5, 2, 1, 38, 1, b'A'];
        for (filtered, tail) in [("", [0, 0].as_slice()), ("B", [1, 1, b'B', 0].as_slice())] {
            let response = CItemStackResponse {
                responses: vec![success(filtered)],
            };
            let mut payload = Vec::new();
            response.write(&mut payload)?;
            assert_eq!(payload, [prefix.as_slice(), tail].concat());
        }
        Ok(())
    }

    #[test]
    fn response_projection_keeps_an_unrelated_success_with_slot_data() -> Result<(), Error> {
        // Request -2, one container and one slot with network ID 19.
        // Current payload also carries a redactable custom name.
        let legacy = [0, 3, 1, 29, 1, 5, 5, 2, 38, 1, b'A', 0];
        let fixed_container_id = [0, 3, 1, 29, 1, 0, 0, 0, 1, 5, 5, 2, 38, 1, b'A', 0];
        let current = [0, 3, 1, 1, 29, 0, 1, 5, 5, 2, 1, 38, 1, b'A', 1, 1, b'B', 0];
        let current_unfiltered = [0, 3, 1, 1, 29, 0, 1, 5, 5, 2, 1, 38, 1, b'A', 0, 0];
        let double_optionals = [
            0, 3, 1, 1, 1, 29, 0, 1, 5, 5, 2, 1, 1, 38, 1, b'A', 1, 1, b'B', 0,
        ];
        let legacy_error = [1, 1].as_slice();
        let current_error = [1, 1, 0].as_slice();
        let double_optional_error = [1, 1, 1, 0].as_slice();
        for (protocol, error, success) in [
            (671, legacy_error, legacy.as_slice()),
            (712, legacy_error, fixed_container_id.as_slice()),
            (2169, double_optional_error, double_optionals.as_slice()),
            (2225, current_error, current.as_slice()),
            (2259, current_error, current_unfiltered.as_slice()),
        ] {
            let payload = [&[2], error, success].concat();
            let expected = [&[1], success].concat();
            let projected =
                CItemStackResponse::retain_responses(&payload, protocol, |id, _, _| id.0 != -1)?;
            assert_eq!(projected.as_deref(), Some(expected.as_slice()));
            let all_superseded =
                CItemStackResponse::retain_responses(&payload, protocol, |_, _, _| false)?;
            assert!(all_superseded.is_none());
            assert!(
                CItemStackResponse::retain_responses(
                    &payload[..payload.len() - 1],
                    protocol,
                    |_, _, _| false
                )
                .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn response_projection_recognizes_status_only_success_with_an_empty_list() -> Result<(), Error>
    {
        // Request -1 succeeded without slot updates. Legacy success always carries
        // the list count, while newer layouts can send an absent or empty list.
        for (protocol, payload) in [
            (671, [1, 0, 1, 0].as_slice()),
            (2169, [1, 0, 1, 1, 1, 0].as_slice()),
            (2259, [1, 0, 1, 1, 0].as_slice()),
        ] {
            let projected = CItemStackResponse::retain_responses(
                payload,
                protocol,
                |id, status, has_containers| id.0 == -1 && status == 0 && !has_containers,
            )?;
            assert!(matches!(projected, Some(Cow::Borrowed(bytes)) if bytes == payload));
        }
        Ok(())
    }

    #[test]
    fn rejects_out_of_range_durability_correction() {
        let slot = ItemStackResponseSlotInfo {
            requested_slot: 0,
            slot: 0,
            amount: 1,
            item_stack_net_id: VarInt(1),
            custom_name: String::new(),
            filtered_custom_name: String::new(),
            durability_correction: VarInt(32768),
        };
        assert!(slot.write(&mut Vec::new()).is_err());
    }
}
