use std::io::{Cursor, Error, ErrorKind, Read, Write};

use pumpkin_data::item::BedrockItem;
use pumpkin_nbt::{Nbt, deserializer::NbtReadHelperBedrockLe};

use crate::{
    codec::var_uint::VarUInt,
    serial::{PacketRead, PacketWrite, write_list},
};

const MAX_USER_DATA_LEN: usize = 1024 * 1024;

pub(super) fn write_user_data<W: Write>(
    writer: &mut W,
    id: i32,
    nbt: &Nbt,
    place_on_blocks: &[String],
    destroy_blocks: &[String],
    shield_blocking_tick: i64,
) -> Result<(), Error> {
    if id == 0 {
        return VarUInt(0).write(writer);
    }

    let mut data = Vec::new();
    if nbt.is_empty() {
        0i16.write(&mut data)?;
    } else {
        (-1i16).write(&mut data)?;
        1i8.write(&mut data)?;
        // Unlike in the rest of a packet, the numbers have a fixed width here.
        let nbt = nbt.clone().try_write_bedrock_le().map_err(Error::other)?;
        data.write_all(&nbt)?;
    }
    write_user_data_strings(&mut data, place_on_blocks)?;
    write_user_data_strings(&mut data, destroy_blocks)?;
    if id == i32::from(BedrockItem::SHIELD.id) {
        shield_blocking_tick.write(&mut data)?;
    }
    write_list(writer, &data)
}

pub(super) fn read_user_data<R: Read>(reader: &mut R) -> Result<Vec<u8>, Error> {
    let len = VarUInt::read(reader)?.0 as usize;
    if len > MAX_USER_DATA_LEN {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "item user data exceeds 1MB limit",
        ));
    }
    let mut data = vec![0; len];
    reader.read_exact(&mut data)?;
    Ok(data)
}

fn write_user_data_strings<W: Write>(writer: &mut W, values: &[String]) -> Result<(), Error> {
    (values.len() as i32).write(writer)?;
    for value in values {
        let bytes = value.as_bytes();
        let len = u16::try_from(bytes.len())
            .map_err(|_| Error::new(ErrorKind::InvalidInput, "item string too long"))?;
        len.write(writer)?;
        writer.write_all(bytes)?;
    }
    Ok(())
}

fn read_user_data_strings<R: Read>(reader: &mut R) -> Result<Vec<String>, Error> {
    let len = i32::read(reader)?;
    if !(0..=1024).contains(&len) {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "item string array length out of bounds",
        ));
    }
    let mut values = Vec::with_capacity((len as usize).min(32));
    for _ in 0..len {
        let str_len = usize::from(u16::read(reader)?);
        if str_len > 32767 {
            return Err(Error::new(ErrorKind::InvalidData, "item string too long"));
        }
        let mut bytes = vec![0; str_len];
        reader.read_exact(&mut bytes)?;
        values.push(
            String::from_utf8(bytes).map_err(|error| Error::new(ErrorKind::InvalidData, error))?,
        );
    }
    Ok(values)
}

pub(super) fn parse_user_data(
    user_data: &[u8],
    is_shield: bool,
) -> Result<(Nbt, Vec<String>, Vec<String>, i64), Error> {
    if user_data.is_empty() {
        return Ok((Nbt::default(), Vec::new(), Vec::new(), 0));
    }

    let mut cursor = Cursor::new(user_data);
    let nbt_version = i16::read(&mut cursor)?;
    let nbt_data = if nbt_version == -1 {
        let _version = i8::read(&mut cursor)?;
        let mut nbt_reader = NbtReadHelperBedrockLe::new(&mut cursor);
        Nbt::read(&mut nbt_reader).map_err(|error| Error::new(ErrorKind::InvalidData, error))?
    } else {
        Nbt::default()
    };
    let place_on_blocks = read_user_data_strings(&mut cursor)?;
    let destroy_blocks = read_user_data_strings(&mut cursor)?;
    let shield_blocking_tick = if is_shield {
        i64::read(&mut cursor)?
    } else {
        0
    };
    Ok((
        nbt_data,
        place_on_blocks,
        destroy_blocks,
        shield_blocking_tick,
    ))
}
