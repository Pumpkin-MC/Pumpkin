use crate::pumpkin;
pub use pumpkin::plugin::common::{
    NbtEntry as WitNbtEntry, NbtTag as WitNbtTag, NbtTree as WitNbtTree,
};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_plugin_host::common::{from_nbt_tree, to_nbt_tree};

#[must_use]
pub fn to_wit_nbt_tree(tag: NbtTag) -> WitNbtTree {
    to_nbt_tree(tag).into()
}

pub fn from_wit_nbt_tree(tree: &WitNbtTree) -> Result<NbtTag, String> {
    from_nbt_tree(&tree.clone().into())
}
