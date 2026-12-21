pub mod deserializer;
pub mod serializer;
pub use pumpkin_macros::{PacketRead, PacketReadSlice, PacketWrite};
use std::io::{Error, ErrorKind, Read, Write};

use crate::codec::var_uint::VarUInt;

pub trait PacketWrite {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error>;
    fn write_be<W: Write>(&self, _writer: &mut W) -> Result<(), Error> {
        Err(Error::other("Not implemented"))
    }
    fn write_many<W: Write>(items: &[Self], writer: &mut W) -> Result<(), Error>
    where
        Self: Sized,
    {
        for item in items {
            item.write(writer)?;
        }
        Ok(())
    }
}

pub trait PacketRead: Sized {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error>;
    fn read_be<R: Read>(_reader: &mut R) -> Result<Self, Error> {
        Err(Error::other("Not implemented"))
    }
    fn read_many<R: Read>(reader: &mut R, len: usize) -> Result<Vec<Self>, Error> {
        let mut items = Vec::with_capacity(len.min(1024));
        for _ in 0..len {
            items.push(Self::read(reader)?);
        }
        Ok(items)
    }
}

pub trait PacketReadSlice<'a>: Sized {
    fn read_slice(buf: &mut &'a [u8]) -> Result<Self, Error>;
    fn read_many_slice(buf: &mut &'a [u8], len: usize) -> Result<Vec<Self>, Error> {
        let mut items = Vec::with_capacity(len.min(1024));
        for _ in 0..len {
            items.push(Self::read_slice(buf)?);
        }
        Ok(items)
    }
}

pub trait PacketCollectionReadSlice<'a>: Sized {
    fn read_collection_slice(buf: &mut &'a [u8], len: usize) -> Result<Self, Error>;
}

pub trait PacketCollectionRead: Sized {
    fn read_collection<R: Read>(reader: &mut R, len: usize) -> Result<Self, Error>;
}

pub trait PacketCollectionWrite {
    fn collection_len(&self) -> usize;
    fn write_collection<W: Write>(&self, writer: &mut W) -> Result<(), Error>;
}

impl<T: ?Sized + PacketCollectionWrite> PacketWrite for T {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(
            u32::try_from(self.collection_len())
                .map_err(|_| Error::new(ErrorKind::InvalidData, "length exceeds 32-bit maximum"))?,
        )
        .write(writer)?;
        self.write_collection(writer)
    }
}
