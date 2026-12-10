use crate::pumpkin;
use crate::state::PluginHostState;
pub use pumpkin::plugin::common::{
    NbtEntry as WitNbtEntry, NbtTag as WitNbtTag, NbtTree as WitNbtTree,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

impl pumpkin::plugin::common::Host for PluginHostState {}

pub fn push_wit_nbt_tag(tag: NbtTag, tags: &mut Vec<WitNbtTag>) -> u32 {
    let index = tags.len() as u32;
    tags.push(WitNbtTag::Byte(0));
    let tag = match tag {
        NbtTag::End => WitNbtTag::Compound(Vec::new()),
        NbtTag::Byte(value) => WitNbtTag::Byte(value),
        NbtTag::Short(value) => WitNbtTag::Short(value),
        NbtTag::Int(value) => WitNbtTag::Int(value),
        NbtTag::Long(value) => WitNbtTag::Long(value),
        NbtTag::Float(value) => WitNbtTag::Float(value),
        NbtTag::Double(value) => WitNbtTag::Double(value),
        NbtTag::ByteArray(value) => WitNbtTag::ByteArray(value.into_vec()),
        NbtTag::String(value) => WitNbtTag::StringTag(value.into()),
        NbtTag::List(value) => WitNbtTag::ListTag(
            value
                .into_iter()
                .map(|value| push_wit_nbt_tag(value, tags))
                .collect(),
        ),
        NbtTag::Compound(value) => WitNbtTag::Compound(
            value
                .child_tags
                .into_iter()
                .map(|(key, value)| WitNbtEntry {
                    key: key.into(),
                    value: push_wit_nbt_tag(value, tags),
                })
                .collect(),
        ),
        NbtTag::IntArray(value) => WitNbtTag::IntArray(value),
        NbtTag::LongArray(value) => WitNbtTag::LongArray(value),
    };
    tags[index as usize] = tag;
    index
}

#[must_use]
pub fn to_wit_nbt_tree(tag: NbtTag) -> WitNbtTree {
    let mut tags = Vec::new();
    let root = push_wit_nbt_tag(tag, &mut tags);
    WitNbtTree { root, tags }
}

/// Most entries one batched host call accepts; plugins split larger edits into several calls.
const MAX_BATCH_LEN: usize = 65_536;

pub(crate) fn check_batch_len(len: usize) -> wasmtime::Result<()> {
    if len > MAX_BATCH_LEN {
        return Err(wasmtime::Error::msg(format!(
            "batch of {len} entries exceeds the limit of {MAX_BATCH_LEN}"
        )));
    }
    Ok(())
}

const MAX_WIT_NBT_NODES: usize = 65_536;
const MAX_WIT_NBT_DEPTH: usize = 512;

pub fn from_wit_nbt_tree(tree: &WitNbtTree) -> Result<NbtTag, String> {
    fn read_tag(
        index: u32,
        tags: &[WitNbtTag],
        visiting: &mut Vec<u32>,
        remaining_nodes: &mut usize,
    ) -> Result<NbtTag, String> {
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
            WitNbtTag::Byte(value) => NbtTag::Byte(*value),
            WitNbtTag::Short(value) => NbtTag::Short(*value),
            WitNbtTag::Int(value) => NbtTag::Int(*value),
            WitNbtTag::Long(value) => NbtTag::Long(*value),
            WitNbtTag::Float(value) => NbtTag::Float(*value),
            WitNbtTag::Double(value) => NbtTag::Double(*value),
            WitNbtTag::ByteArray(value) => NbtTag::ByteArray(value.clone().into()),
            WitNbtTag::StringTag(value) => NbtTag::String(value.clone().into()),
            WitNbtTag::ListTag(value) => NbtTag::List(
                value
                    .iter()
                    .map(|value| read_tag(*value, tags, visiting, remaining_nodes))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            WitNbtTag::Compound(value) => NbtTag::Compound(NbtCompound {
                child_tags: value
                    .iter()
                    .map(|entry| {
                        read_tag(entry.value, tags, visiting, remaining_nodes)
                            .map(|value| (entry.key.clone().into(), value))
                    })
                    .collect::<Result<_, _>>()?,
            }),
            WitNbtTag::IntArray(value) => NbtTag::IntArray(value.clone()),
            WitNbtTag::LongArray(value) => NbtTag::LongArray(value.clone()),
        };
        visiting.pop();
        Ok(tag)
    }

    let mut remaining_nodes = MAX_WIT_NBT_NODES;
    read_tag(tree.root, &tree.tags, &mut Vec::new(), &mut remaining_nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_wit_nbt_tree_rejects_cycles() {
        let tree = WitNbtTree {
            root: 0,
            tags: vec![WitNbtTag::ListTag(vec![0])],
        };
        let err = from_wit_nbt_tree(&tree).unwrap_err();
        assert!(err.contains("cycle"), "unexpected error: {err}");
    }

    #[test]
    fn from_wit_nbt_tree_rejects_dag_blowup() {
        let mut tags = vec![WitNbtTag::Byte(1)];
        for i in 0..20 {
            tags.push(WitNbtTag::ListTag(vec![i, i]));
        }
        let tree = WitNbtTree {
            root: (tags.len() - 1) as u32,
            tags,
        };
        let err = from_wit_nbt_tree(&tree).unwrap_err();
        assert!(err.contains("node limit"), "unexpected error: {err}");
    }

    #[test]
    fn from_wit_nbt_tree_rejects_excessive_depth() {
        let mut tags = vec![WitNbtTag::Byte(1)];
        for i in 0..MAX_WIT_NBT_DEPTH {
            tags.push(WitNbtTag::ListTag(vec![i as u32]));
        }
        let tree = WitNbtTree {
            root: (tags.len() - 1) as u32,
            tags,
        };
        let err = from_wit_nbt_tree(&tree).unwrap_err();
        assert!(err.contains("depth limit"), "unexpected error: {err}");
    }
}
