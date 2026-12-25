use std::io::{Error, ErrorKind, Read};

use crate::{
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::PacketRead,
};

#[derive(Debug)]
pub struct Bitset<const N: usize> {
    pub bits: u128,
}

impl<const N: usize> Bitset<N> {
    pub fn get<T: Into<usize>>(&self, index: T) -> bool {
        let index: usize = index.into();
        assert!(index <= N, "");
        (self.bits & (1 << index)) != 0
    }

    pub fn set<T: Into<usize>>(&mut self, index: T, value: bool) {
        let index: usize = index.into();
        assert!(index <= N, "");
        if value {
            self.bits |= 1 << index;
        } else {
            self.bits &= !(1 << index);
        }
    }
}

impl<const N: usize> Default for Bitset<N> {
    fn default() -> Self {
        assert!(N <= 80,);
        Self { bits: 0 }
    }
}

impl<const N: usize> PacketRead for Bitset<N> {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let count = VarUInt::read(reader)?.0;
        if count as usize > N {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("too many flags: {count}"),
            ));
        }
        let mut bitset = Self::default();
        for _ in 0..count {
            let flag = VarInt::read(reader)?.0;
            let index = usize::try_from(flag)
                .ok()
                .filter(|index| *index < N)
                .ok_or_else(|| {
                    Error::new(ErrorKind::InvalidData, format!("invalid flag {flag}"))
                })?;
            if bitset.get(index) {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("duplicate flag {flag}"),
                ));
            }
            bitset.set(index, true);
        }
        Ok(bitset)
    }
}
