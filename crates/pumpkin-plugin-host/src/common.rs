//! Provides common types and utilities used across the entire plugin API.

use pumpkin_macros::api;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag as InternalNbtTag;
use pumpkin_util::math::position::BlockPos as InternalBlockPos;

pub const API_SINCE: &str = "0.1.0";

/// Used as a placeholder when codegen can't map a Rust type to a WIT one.
#[api]
#[derive(Clone, Copy)]
pub enum InexpressibleHostType {
    Setinel,
}

/// Serialized text component as a postcard byte array.
/// Use the text-component resource from the text interface instead.
#[api(since = "0.1.0", deprecated = "0.1.0")]
pub type RawTextComponent = Vec<u8>;

/// One entry of a player's game profile, such as a skin texture or a cape.
#[api]
#[derive(Clone)]
pub struct ProfileProperty {
    /// The property name, for example `textures`.
    pub name: String,
    /// The property value, usually base64 encoded.
    pub value: String,
    /// The Mojang signature for `value`, when the property is signed.
    pub signature: Option<String>,
}

/// Represents one entry in an NBT compound tag.
#[api]
#[derive(Clone)]
pub struct NbtEntry {
    pub key: String,
    pub value: u32,
}

/// Represents a Minecraft NBT tag tree.
/// Trees decoded by the host are bounded to 65,536 visited nodes and a nesting depth of 512.
#[api]
#[derive(Clone)]
pub struct NbtTree {
    pub root: u32,
    pub tags: Vec<NbtTag>,
}

/// Represents a Minecraft NBT tag.
#[api]
#[derive(Clone)]
pub enum NbtTag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    StringTag(String),
    ListTag(Vec<u32>),
    Compound(Vec<NbtEntry>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

/// A position in the world grid (integers).
#[api]
#[derive(Clone, Copy)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl From<InternalBlockPos> for BlockPos {
    fn from(pos: InternalBlockPos) -> Self {
        Self {
            x: pos.0.x,
            y: pos.0.y,
            z: pos.0.z,
        }
    }
}

impl From<BlockPos> for InternalBlockPos {
    fn from(pos: BlockPos) -> Self {
        Self::new(pos.x, pos.y, pos.z)
    }
}

/// A precise coordinate in the world (floats).
#[api]
pub type Position = (f64, f64, f64);

/// Represents the hands of a player.
#[api(structural)]
pub type Hand = pumpkin_util::Hand;

/// Represents the game modes available in Minecraft.
#[api(structural)]
pub type GameMode = pumpkin_util::GameMode;

/// The 16 base Minecraft colors.
#[api(structural)]
pub type NamedColor = pumpkin_util::text::color::NamedColor;

/// An RGB color represented by its red, green, and blue components.
#[api(structural(red = "r", green = "g", blue = "b"))]
pub type RgbColor = pumpkin_util::text::color::RGBColor;

/// An ARGB color with alpha (transparency) channel.
#[api(structural(alpha = "a", red = "r", green = "g", blue = "b"))]
pub type ArgbColor = pumpkin_util::text::color::ARGBColor;

/// Represents the type of click interaction in a GUI.
#[api]
#[derive(Clone, Copy)]
pub enum ClickType {
    Left,
    Right,
    ShiftLeft,
    ShiftRight,
    Middle,
    Drop,
    ControlDrop,
    DoubleClick,
    NumberKey,
    Unknown,
}

/// Represents the various poses an entity can be in.
#[api(mirror = pumpkin_data::entity::EntityPose)]
#[derive(Clone, Copy)]
pub enum EntityPose {
    Standing,
    FallFlying,
    Sleeping,
    Swimming,
    SpinAttack,
    Crouching,
    LongJumping,
    Dying,
    Croaking,
    UsingTongue,
    Sitting,
    Roaring,
    Sniffing,
    Emerging,
    Digging,
    Sliding,
    Shooting,
    Inhaling,
}

/// All Minecraft-supported locales.
#[api(structural)]
pub type Locale = pumpkin_util::translation::Locale;

pub const MAX_WIT_NBT_NODES: usize = 65_536;
pub const MAX_WIT_NBT_DEPTH: usize = 512;

pub fn push_nbt_tag(tag: InternalNbtTag, tags: &mut Vec<NbtTag>) -> u32 {
    let index = tags.len() as u32;
    tags.push(NbtTag::Byte(0));
    let tag = match tag {
        InternalNbtTag::End => NbtTag::Compound(Vec::new()),
        InternalNbtTag::Byte(value) => NbtTag::Byte(value),
        InternalNbtTag::Short(value) => NbtTag::Short(value),
        InternalNbtTag::Int(value) => NbtTag::Int(value),
        InternalNbtTag::Long(value) => NbtTag::Long(value),
        InternalNbtTag::Float(value) => NbtTag::Float(value),
        InternalNbtTag::Double(value) => NbtTag::Double(value),
        InternalNbtTag::ByteArray(value) => NbtTag::ByteArray(value.into_vec()),
        InternalNbtTag::String(value) => NbtTag::StringTag(value.into()),
        InternalNbtTag::List(value) => NbtTag::ListTag(
            value
                .into_iter()
                .map(|value| push_nbt_tag(value, tags))
                .collect(),
        ),
        InternalNbtTag::Compound(value) => NbtTag::Compound(
            value
                .child_tags
                .into_iter()
                .map(|(key, value)| NbtEntry {
                    key: key.into(),
                    value: push_nbt_tag(value, tags),
                })
                .collect(),
        ),
        InternalNbtTag::IntArray(value) => NbtTag::IntArray(value),
        InternalNbtTag::LongArray(value) => NbtTag::LongArray(value),
    };
    tags[index as usize] = tag;
    index
}

impl From<InternalNbtTag> for NbtTree {
    fn from(tag: InternalNbtTag) -> Self {
        let mut tags = Vec::new();
        let root = push_nbt_tag(tag, &mut tags);
        Self { root, tags }
    }
}

impl TryFrom<&NbtTree> for InternalNbtTag {
    type Error = String;

    fn try_from(tree: &NbtTree) -> Result<Self, Self::Error> {
        fn read_tag(
            index: u32,
            tags: &[NbtTag],
            visiting: &mut Vec<u32>,
            remaining_nodes: &mut usize,
        ) -> Result<InternalNbtTag, String> {
            let Some(tag) = tags.get(index as usize) else {
                return Err(format!("NBT tag index {index} is out of bounds"));
            };
            if visiting.len() >= MAX_WIT_NBT_DEPTH {
                return Err(format!(
                    "NBT tag tree exceeds maximum depth limit of {MAX_WIT_NBT_DEPTH}"
                ));
            }
            if *remaining_nodes == 0 {
                return Err(format!(
                    "NBT tag tree exceeds maximum node limit of {MAX_WIT_NBT_NODES}"
                ));
            }
            *remaining_nodes -= 1;
            if visiting.contains(&index) {
                return Err(format!("NBT tag tree contains a cycle at index {index}"));
            }
            visiting.push(index);
            let tag = match tag {
                NbtTag::Byte(value) => InternalNbtTag::Byte(*value),
                NbtTag::Short(value) => InternalNbtTag::Short(*value),
                NbtTag::Int(value) => InternalNbtTag::Int(*value),
                NbtTag::Long(value) => InternalNbtTag::Long(*value),
                NbtTag::Float(value) => InternalNbtTag::Float(*value),
                NbtTag::Double(value) => InternalNbtTag::Double(*value),
                NbtTag::ByteArray(value) => InternalNbtTag::ByteArray(value.clone().into()),
                NbtTag::StringTag(value) => InternalNbtTag::String(value.clone().into()),
                NbtTag::ListTag(value) => InternalNbtTag::List(
                    value
                        .iter()
                        .map(|value| read_tag(*value, tags, visiting, remaining_nodes))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                NbtTag::Compound(value) => InternalNbtTag::Compound(NbtCompound {
                    child_tags: value
                        .iter()
                        .map(|entry| {
                            read_tag(entry.value, tags, visiting, remaining_nodes)
                                .map(|value| (entry.key.clone().into(), value))
                        })
                        .collect::<Result<_, _>>()?,
                }),
                NbtTag::IntArray(value) => InternalNbtTag::IntArray(value.clone()),
                NbtTag::LongArray(value) => InternalNbtTag::LongArray(value.clone()),
            };
            visiting.pop();
            Ok(tag)
        }

        let mut remaining_nodes = MAX_WIT_NBT_NODES;
        read_tag(tree.root, &tree.tags, &mut Vec::new(), &mut remaining_nodes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_nbt_tree_rejects_cycles() {
        let tree = NbtTree {
            root: 0,
            tags: vec![NbtTag::ListTag(vec![0])],
        };
        let result = InternalNbtTag::try_from(&tree);
        assert!(
            matches!(&result, Err(err) if err.contains("cycle")),
            "unexpected result: {result:?}"
        );
    }

    #[test]
    fn from_nbt_tree_rejects_dag_blowup() {
        let mut tags = vec![NbtTag::Byte(1)];
        for i in 0..20 {
            tags.push(NbtTag::ListTag(vec![i, i]));
        }
        let tree = NbtTree {
            root: (tags.len() - 1) as u32,
            tags,
        };
        let result = InternalNbtTag::try_from(&tree);
        assert!(
            matches!(&result, Err(err) if err.contains("node limit")),
            "unexpected result: {result:?}"
        );
    }

    #[test]
    fn from_nbt_tree_rejects_excessive_depth() {
        let mut tags = vec![NbtTag::Byte(1)];
        for i in 0..MAX_WIT_NBT_DEPTH {
            tags.push(NbtTag::ListTag(vec![i as u32]));
        }
        let tree = NbtTree {
            root: (tags.len() - 1) as u32,
            tags,
        };
        let result = InternalNbtTag::try_from(&tree);
        assert!(
            matches!(&result, Err(err) if err.contains("depth limit")),
            "unexpected result: {result:?}"
        );
    }
}
