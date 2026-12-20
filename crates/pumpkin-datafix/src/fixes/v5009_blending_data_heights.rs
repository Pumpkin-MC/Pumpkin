//! Vanilla `BlendingDataNoValueHeightFix` (data version 5009).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{DataFixType, FixContext};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Chunk {
        return;
    }

    if let Some(NbtTag::Compound(blending_data)) = nbt.child_tags.get_mut("blending_data")
        && let Some(NbtTag::List(heights)) = blending_data.child_tags.get_mut("heights")
    {
        for height in heights {
            let val = match *height {
                NbtTag::Double(d) => d,
                NbtTag::Float(f) => f64::from(f),
                NbtTag::Int(i) => f64::from(i),
                NbtTag::Long(l) => l as f64,
                NbtTag::Short(s) => f64::from(s),
                NbtTag::Byte(b) => f64::from(b),
                _ => f64::MAX,
            };
            *height = if val == f64::MAX {
                NbtTag::Float(f32::MAX)
            } else {
                NbtTag::Float(val as f32)
            };
        }
    }
}
