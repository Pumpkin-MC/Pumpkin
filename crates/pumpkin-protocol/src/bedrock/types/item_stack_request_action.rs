use std::io::{Error, ErrorKind, Read};

use crate::{
    VarInt,
    bedrock::types::{ItemStackRequestSlotInfo, StackRequestItem},
    codec::var_uint::VarUInt,
    serial::PacketRead,
};

#[derive(Debug)]
pub enum ItemStackRequestAction {
    Take {
        count: u8,
        source: ItemStackRequestSlotInfo,
        destination: ItemStackRequestSlotInfo,
    },
    Place {
        count: u8,
        source: ItemStackRequestSlotInfo,
        destination: ItemStackRequestSlotInfo,
    },
    Swap {
        slot1: ItemStackRequestSlotInfo,
        slot2: ItemStackRequestSlotInfo,
    },
    Drop {
        count: u8,
        source: ItemStackRequestSlotInfo,
        randomly: bool,
    },
    Destroy {
        count: u8,
        source: ItemStackRequestSlotInfo,
    },
    Consume {
        count: u8,
        source: ItemStackRequestSlotInfo,
    },
    Create {
        result_index: u8,
    },
    LabTableCombine,
    BeaconPayment {
        primary_effect_id: VarInt,
        secondary_effect_id: VarInt,
    },
    MineBlock {
        hotbar_slot: VarInt,
        predicted_durability: VarInt,
        stack_id: VarInt,
    },
    CraftRecipe {
        recipe_id: VarUInt,
        repetitions: u8,
    },
    CraftRecipeAuto {
        recipe_id: VarUInt,
        repetitions: u8,
    },
    CraftCreative {
        creative_item_id: VarUInt,
        repetitions: u8,
    },
    Optional {
        recipe_id: VarUInt,
        filter_string_index: i32,
    },
    Grindstone {
        recipe_id: VarUInt,
        repair_cost: VarInt,
        repetitions: u8,
    },
    Loom {
        pattern_id: String,
        repetitions: u8,
    },
    CraftDiscPress {
        track_sound_event_id: String,
        repetitions: u8,
    },
    CraftNonImplemented,
    CraftResultsDeprecated {
        result_items: Vec<StackRequestItem>,
        times_crafted: u8,
    },
}

const MAX_COLLECTION_LENGTH: u32 = 1024;

fn collection_length<R: Read>(reader: &mut R, name: &str) -> Result<usize, Error> {
    let len = VarUInt::read(reader)?.0;
    if len > MAX_COLLECTION_LENGTH {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{name} length {len} exceeds {MAX_COLLECTION_LENGTH}"),
        ));
    }
    Ok(len as usize)
}

impl PacketRead for ItemStackRequestAction {
    #[allow(clippy::too_many_lines)]
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let action_type = VarUInt::read(buf)?.0;
        let _legacy_action_type = u8::read(buf)?;
        match action_type {
            0 => Ok(Self::Take {
                count: u8::read(buf)?,
                source: ItemStackRequestSlotInfo::read(buf)?,
                destination: ItemStackRequestSlotInfo::read(buf)?,
            }),
            1 => Ok(Self::Place {
                count: u8::read(buf)?,
                source: ItemStackRequestSlotInfo::read(buf)?,
                destination: ItemStackRequestSlotInfo::read(buf)?,
            }),
            2 => Ok(Self::Swap {
                slot1: ItemStackRequestSlotInfo::read(buf)?,
                slot2: ItemStackRequestSlotInfo::read(buf)?,
            }),
            3 => Ok(Self::Drop {
                count: u8::read(buf)?,
                source: ItemStackRequestSlotInfo::read(buf)?,
                randomly: bool::read(buf)?,
            }),
            4 => Ok(Self::Destroy {
                count: u8::read(buf)?,
                source: ItemStackRequestSlotInfo::read(buf)?,
            }),
            5 => Ok(Self::Consume {
                count: u8::read(buf)?,
                source: ItemStackRequestSlotInfo::read(buf)?,
            }),
            6 => Ok(Self::Create {
                result_index: u8::read(buf)?,
            }),
            7 => Ok(Self::LabTableCombine),
            8 => Ok(Self::BeaconPayment {
                primary_effect_id: VarInt::read(buf)?,
                secondary_effect_id: VarInt::read(buf)?,
            }),
            9 => Ok(Self::MineBlock {
                hotbar_slot: VarInt::read(buf)?,
                predicted_durability: VarInt::read(buf)?,
                stack_id: VarInt(i32::read(buf)?),
            }),
            10 => Ok(Self::CraftRecipe {
                recipe_id: VarUInt::read(buf)?,
                repetitions: u8::read(buf)?,
            }),
            11 => {
                let recipe_id = VarUInt::read(buf)?;
                let repetitions = u8::read(buf)?;
                let count = collection_length(buf, "auto-craft ingredients")?;
                for _ in 0..count {
                    skip_autocraft_ingredient(buf)?;
                }
                Ok(Self::CraftRecipeAuto {
                    recipe_id,
                    repetitions,
                })
            }
            12 => Ok(Self::CraftCreative {
                creative_item_id: VarUInt::read(buf)?,
                repetitions: u8::read(buf)?,
            }),
            13 => Ok(Self::Optional {
                recipe_id: VarUInt::read(buf)?,
                filter_string_index: i32::read(buf)?,
            }),
            14 => Ok(Self::Grindstone {
                recipe_id: VarUInt(i32::read(buf)? as u32),
                repetitions: u8::read(buf)?,
                repair_cost: VarInt::read(buf)?,
            }),
            15 => Ok(Self::Loom {
                pattern_id: String::read(buf)?,
                repetitions: u8::read(buf)?,
            }),
            16 => Ok(Self::CraftDiscPress {
                track_sound_event_id: String::read(buf)?,
                repetitions: u8::read(buf)?,
            }),
            17 => Ok(Self::CraftNonImplemented),
            18 => {
                let result_items_len = collection_length(buf, "craft result items")?;
                let mut result_items = Vec::with_capacity(result_items_len);
                for _ in 0..result_items_len {
                    result_items.push(StackRequestItem::read(buf)?);
                }
                let times_crafted = u8::read(buf)?;
                Ok(Self::CraftResultsDeprecated {
                    result_items,
                    times_crafted,
                })
            }
            _ => Err(Error::new(
                ErrorKind::InvalidData,
                format!("Unknown ItemStackRequestAction ID: {action_type}"),
            )),
        }
    }
}

fn skip_autocraft_ingredient<R: Read>(reader: &mut R) -> Result<(), Error> {
    let descriptor_type = VarUInt::read(reader)?.0;
    let _legacy_type = u8::read(reader)?;
    match descriptor_type {
        0 => {}
        1 => {
            let _identifier = String::read(reader)?;
            let _aux = VarInt::read(reader)?;
        }
        2 => {
            let _expression = String::read(reader)?;
            let _version = i16::read(reader)?;
        }
        3 => {
            let _tag = String::read(reader)?;
        }
        _ => {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("unknown item descriptor type {descriptor_type}"),
            ));
        }
    }
    let _count = u16::read(reader)?;
    Ok(())
}
