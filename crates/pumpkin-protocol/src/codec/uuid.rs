use std::io::{Error, Read, Write};

use uuid::Uuid;

use crate::serial::{PacketRead, PacketReadSlice, PacketWrite};

/// Bedrock sends the two halves as little-endian numbers.
impl PacketWrite for Uuid {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let (most, least) = self.as_u64_pair();
        most.write(writer)?;
        least.write(writer)
    }
}

impl PacketRead for Uuid {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let most = u64::read(reader)?;
        Ok(Self::from_u64_pair(most, u64::read(reader)?))
    }
}

impl<'a> PacketReadSlice<'a> for Uuid {
    fn read_slice(buf: &mut &'a [u8]) -> Result<Self, Error> {
        Self::read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_are_little_endian() {
        let uuid = Uuid::from_u128(0x0001_0203_0405_0607_0809_0a0b_0c0d_0e0f);
        let mut bytes = Vec::new();
        uuid.write(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            [7, 6, 5, 4, 3, 2, 1, 0, 15, 14, 13, 12, 11, 10, 9, 8]
        );
        assert_eq!(Uuid::read(&mut bytes.as_slice()).unwrap(), uuid);
    }
}
