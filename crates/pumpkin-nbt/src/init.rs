use crate::{Nbt, NbtCompound, tag::NbtTag};

/// A named NBT document that can be defined in a constant or static.
#[derive(Clone, Copy, Debug)]
pub struct NbtInit {
    pub name: &'static str,
    pub root_tag: NbtCompoundInit,
}

/// Static compound entries, inserted in slice order when materialized.
#[derive(Clone, Copy, Debug)]
pub struct NbtCompoundInit(pub &'static [(&'static str, NbtTagInit)]);

/// A tag whose variable-length data is backed by static slices.
#[derive(Clone, Copy, Debug)]
pub enum NbtTagInit {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(&'static [i8]),
    String(&'static str),
    List(&'static [Self]),
    Compound(NbtCompoundInit),
    IntArray(&'static [i32]),
    LongArray(&'static [i64]),
}

impl From<&NbtInit> for Nbt {
    fn from(value: &NbtInit) -> Self {
        Self::new(value.name.into(), (&value.root_tag).into())
    }
}

impl From<&NbtCompoundInit> for NbtCompound {
    fn from(value: &NbtCompoundInit) -> Self {
        let mut compound = Self::new();
        for (name, tag) in value.0 {
            compound.put(name, tag);
        }
        compound
    }
}

impl From<&NbtTagInit> for NbtTag {
    fn from(value: &NbtTagInit) -> Self {
        match *value {
            NbtTagInit::Byte(v) => Self::Byte(v),
            NbtTagInit::Short(v) => Self::Short(v),
            NbtTagInit::Int(v) => Self::Int(v),
            NbtTagInit::Long(v) => Self::Long(v),
            NbtTagInit::Float(v) => Self::Float(v),
            NbtTagInit::Double(v) => Self::Double(v),
            NbtTagInit::ByteArray(v) => Self::ByteArray(v.into()),
            NbtTagInit::String(v) => Self::String(v.into()),
            NbtTagInit::List(v) => Self::List(v.iter().map(Self::from).collect()),
            NbtTagInit::Compound(ref v) => Self::Compound(v.into()),
            NbtTagInit::IntArray(v) => Self::IntArray(v.into()),
            NbtTagInit::LongArray(v) => Self::LongArray(v.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialize_nested_document() {
        const ENTRY: NbtCompoundInit =
            NbtCompoundInit(&[("ids", NbtTagInit::IntArray(&[-1, 256]))]);
        static DOC: NbtInit = NbtInit {
            name: "root",
            root_tag: NbtCompoundInit(&[(
                "entries",
                NbtTagInit::List(&[NbtTagInit::Compound(ENTRY)]),
            )]),
        };

        let nbt = Nbt::from(&DOC);
        assert_eq!(nbt.name, "root");
        let [NbtTag::Compound(entry)] = nbt.get_list("entries").unwrap() else {
            panic!("expected a list containing one compound");
        };
        assert_eq!(entry.get_int_array("ids"), Some([-1, 256].as_slice()));
    }
}
