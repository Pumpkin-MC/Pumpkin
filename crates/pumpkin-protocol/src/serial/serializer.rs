use std::{
    borrow::Cow,
    io::{Error, Write},
    net::SocketAddr,
};

use pumpkin_nbt::{Nbt, NbtCompound};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};

use crate::{
    codec::var_int::VarInt,
    serial::{PacketCollectionWrite, PacketWrite},
};

impl PacketWrite for bool {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&if *self { [1] } else { [0] }).map(|_| ())
    }
}

impl PacketWrite for i8 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }
}

impl PacketWrite for i16 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }
}

impl PacketWrite for i32 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }

    fn write_be<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_be_bytes()).map(|_| ())
    }
}

impl PacketWrite for i64 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }

    fn write_be<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_be_bytes()).map(|_| ())
    }
}

impl PacketWrite for u8 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }
    fn write_many<W: Write>(items: &[Self], writer: &mut W) -> Result<(), Error> {
        writer.write_all(items)
    }
}

impl PacketWrite for u16 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }

    fn write_be<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_be_bytes()).map(|_| ())
    }
}

impl PacketWrite for u32 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }

    fn write_be<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_be_bytes()).map(|_| ())
    }
}

impl PacketWrite for u64 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }

    fn write_be<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_be_bytes()).map(|_| ())
    }
}

impl PacketWrite for f32 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }
}

impl PacketWrite for f64 {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write(&self.to_le_bytes()).map(|_| ())
    }
}

impl<T: PacketWrite, const N: usize> PacketWrite for [T; N] {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        for item in self {
            item.write(writer)?;
        }
        Ok(())
    }
}

impl<T: PacketWrite> PacketCollectionWrite for Vec<T> {
    fn collection_len(&self) -> usize {
        self.len()
    }

    fn write_collection<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        T::write_many(self, writer)
    }
}

impl<T: PacketWrite> PacketCollectionWrite for &'_ [T] {
    fn collection_len(&self) -> usize {
        self.len()
    }

    fn write_collection<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        T::write_many(self, writer)
    }
}

impl PacketCollectionWrite for String {
    fn collection_len(&self) -> usize {
        self.len()
    }

    fn write_collection<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write_all(self.as_bytes())
    }
}

impl PacketCollectionWrite for bytes::Bytes {
    fn collection_len(&self) -> usize {
        self.len()
    }

    fn write_collection<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write_all(self)
    }
}

impl PacketCollectionWrite for str {
    fn collection_len(&self) -> usize {
        self.len()
    }

    fn write_collection<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write_all(self.as_bytes())
    }
}

impl<T: PacketWrite> PacketWrite for Vector3<T> {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.x.write(writer)?;
        self.y.write(writer)?;
        self.z.write(writer)
    }
}

impl<T: PacketWrite> PacketWrite for Vector2<T> {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.x.write(writer)?;
        self.y.write(writer)
    }
}

impl PacketWrite for BlockPos {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarInt(self.0.x).write(writer)?;
        VarInt(self.0.y).write(writer)?;
        VarInt(self.0.z).write(writer)
    }
}

impl<T: PacketWrite> PacketWrite for Option<T> {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match self {
            Self::Some(value) => {
                true.write(writer)?;
                value.write(writer)
            }
            Self::None => false.write(writer),
        }
    }
}

impl PacketWrite for SocketAddr {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match self {
            // version, addr, port
            Self::V4(addr) => {
                4u8.write(writer)?;
                writer.write_all(&addr.ip().octets())?;
                addr.port().write_be(writer)
            }
            // version, addr_family, port, flow_info, addr, scope_id
            Self::V6(addr) => {
                6u8.write(writer)?;
                10u16.write(writer)?;
                addr.port().write_be(writer)?;
                addr.flowinfo().write_be(writer)?;
                writer.write_all(&addr.ip().octets())?;
                addr.scope_id().write_be(writer)
            }
        }
    }
}

impl PacketCollectionWrite for Cow<'_, str> {
    fn collection_len(&self) -> usize {
        self.as_ref().len()
    }

    fn write_collection<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.as_ref().write_collection(writer)
    }
}

impl PacketWrite for NbtCompound {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write_all(&Nbt::from(self.clone()).write_bedrock())
    }
}
