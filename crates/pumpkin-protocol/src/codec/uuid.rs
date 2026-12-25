use std::io::{Error, Write};

use uuid::Uuid;

use crate::serial::PacketWrite;

/// Two little-endian halves, the most significant one first.
impl PacketWrite for Uuid {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let (most, least) = self.as_u64_pair();
        most.write(writer)?;
        least.write(writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serial::{PacketRead, PacketReadSlice};

    #[test]
    fn halves_are_little_endian() {
        let uuid = Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
        let mut bytes = Vec::new();
        uuid.write(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            [
                0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00, 0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa,
                0x99, 0x88
            ]
        );
        assert_eq!(Uuid::read(&mut bytes.as_slice()).unwrap(), uuid);
        assert_eq!(Uuid::read_slice(&mut bytes.as_slice()).unwrap(), uuid);
    }
}
