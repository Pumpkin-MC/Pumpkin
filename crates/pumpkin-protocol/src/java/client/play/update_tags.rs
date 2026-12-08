use crate::codec::var_int::VarInt;
use crate::packet::MultiVersionJavaPacket;
use crate::{ClientPacket, WritingError, ser::NetworkWriteExt};
use pumpkin_data::{
    packet::clientbound::play::UPDATE_TAGS,
    tag::{RegistryKey, get_registry_key_tags},
};
use pumpkin_util::version::JavaMinecraftVersion;
use std::io::Write;

/// Extra tag entries merged into the static (vanilla) tag data when the
/// `update_tags` packet is written. Used for datapack-defined tags such as
/// `minecraft:quick_actions`.
#[derive(Default)]
pub struct DynamicTags {
    pub categories: Vec<DynamicTagCategory>,
}

impl DynamicTags {
    #[must_use]
    pub fn category(&self, key: RegistryKey) -> Option<&DynamicTagCategory> {
        self.categories.iter().find(|category| category.key == key)
    }

    #[must_use]
    pub fn has_category(&self, key: RegistryKey) -> bool {
        self.category(key).is_some()
    }
}

pub struct DynamicTagCategory {
    pub key: RegistryKey,
    /// Tags defined by datapacks for this registry.
    pub tags: Vec<DynamicTag>,
}

/// One datapack tag: its name, resolved raw entry ids and whether it replaces
/// the static vanilla tag instead of extending it.
#[derive(Clone, Debug)]
pub struct DynamicTag {
    pub name: String,
    pub ids: Vec<u16>,
    pub replace: bool,
}

/// Merged tag entries for one registry: static vanilla data plus dynamic
/// datapack entries (deduplicated, static order preserved).
///
/// Returns `None` when neither source defines tags for this registry.
#[must_use]
pub fn merged_tag_entries(
    version: JavaMinecraftVersion,
    key: RegistryKey,
    dynamic: Option<&DynamicTags>,
) -> Option<Vec<(String, Vec<u16>)>> {
    let static_tags = get_registry_key_tags(version, key);
    let dynamic_tags = dynamic.and_then(|dynamic| dynamic.category(key));
    if static_tags.is_none() && dynamic_tags.is_none() {
        return None;
    }
    let mut entries: Vec<(String, Vec<u16>)> = Vec::new();
    if let Some(map) = static_tags {
        for (name, tag) in map.entries() {
            let dynamic_tag = dynamic_tags
                .and_then(|category| category.tags.iter().find(|tag| tag.name == *name));
            let ids = if let Some(dynamic_tag) = dynamic_tag
                && dynamic_tag.replace
            {
                // `replace: true` discards the static members.
                dynamic_tag.ids.clone()
            } else {
                let mut ids = tag.1.to_vec();
                if let Some(dynamic_tag) = dynamic_tag {
                    for id in &dynamic_tag.ids {
                        if !ids.contains(id) {
                            ids.push(*id);
                        }
                    }
                }
                ids
            };
            entries.push(((*name).to_string(), ids));
        }
    }
    if let Some(category) = dynamic_tags {
        for tag in &category.tags {
            if !entries.iter().any(|(name, _)| name == &tag.name) {
                entries.push((tag.name.clone(), tag.ids.clone()));
            }
        }
    }
    Some(entries)
}

/// Writes one registry's tag list (registry id, tag count, tags) in the
/// modern `update_tags` format.
pub fn write_registry_tags<W: Write>(
    write: &mut W,
    version: JavaMinecraftVersion,
    key: RegistryKey,
    dynamic: Option<&DynamicTags>,
) -> Result<(), WritingError> {
    write.write_string(&format!("minecraft:{}", key.identifier_string()))?;
    let Some(entries) = merged_tag_entries(version, key, dynamic) else {
        // no tags defined for that registry key in this version
        write.write_var_int(&VarInt::from(0))?;
        return Ok(());
    };
    write.write_var_int(&VarInt::from(
        i32::try_from(entries.len())
            .map_err(|_| WritingError::Message("too many tags".to_string()))?,
    ))?;
    for (name, ids) in entries {
        // This is technically a `ResourceLocation` but same thing
        write.write_string_bounded(&name, u16::MAX as usize)?;
        write.write_list(&ids, |p, &id| p.write_var_int(&VarInt::from(id)))?;
    }
    Ok(())
}

pub struct CUpdateTagsPlay<'a> {
    pub tags: &'a [pumpkin_data::tag::RegistryKey],
    pub dynamic: Option<&'a DynamicTags>,
}
impl MultiVersionJavaPacket for CUpdateTagsPlay<'_> {
    fn to_id(version: JavaMinecraftVersion) -> i32 {
        let id = UPDATE_TAGS.to_id(version);
        if id != -1 {
            return id;
        }
        #[allow(clippy::match_same_arms)]
        match version {
            JavaMinecraftVersion::V_1_20_5 => 0x78,
            JavaMinecraftVersion::V_1_20_3 => 0x74,
            JavaMinecraftVersion::V_1_20_2 => 0x70,
            JavaMinecraftVersion::V_1_20 | JavaMinecraftVersion::V_1_19_4 => 0x6E,
            JavaMinecraftVersion::V_1_19_3 => 0x6A,
            JavaMinecraftVersion::V_1_19_1 => 0x6B,
            JavaMinecraftVersion::V_1_19 => 0x68,
            JavaMinecraftVersion::V_1_18_2 | JavaMinecraftVersion::V_1_18 => 0x67,
            JavaMinecraftVersion::V_1_17_1 | JavaMinecraftVersion::V_1_17 => 0x66,
            JavaMinecraftVersion::V_1_16_4
            | JavaMinecraftVersion::V_1_16_3
            | JavaMinecraftVersion::V_1_16_2
            | JavaMinecraftVersion::V_1_16_1
            | JavaMinecraftVersion::V_1_16
            | JavaMinecraftVersion::V_1_14_4
            | JavaMinecraftVersion::V_1_14_3
            | JavaMinecraftVersion::V_1_14_2
            | JavaMinecraftVersion::V_1_14_1
            | JavaMinecraftVersion::V_1_14 => 0x5B,
            JavaMinecraftVersion::V_1_15_2
            | JavaMinecraftVersion::V_1_15_1
            | JavaMinecraftVersion::V_1_15 => 0x5C,
            JavaMinecraftVersion::V_1_13_2
            | JavaMinecraftVersion::V_1_13_1
            | JavaMinecraftVersion::V_1_13 => 0x55,
            _ => -1,
        }
    }
}
impl<'a> CUpdateTagsPlay<'a> {
    #[must_use]
    pub const fn new(tags: &'a [RegistryKey]) -> Self {
        Self {
            tags,
            dynamic: None,
        }
    }

    /// Like [`Self::new`], but merges `dynamic` tag entries on top of the
    /// static vanilla data. Entries that already exist in the static data get
    /// the extra ids appended (deduplicated); new tag names are added.
    #[must_use]
    pub const fn new_with_dynamic(tags: &'a [RegistryKey], dynamic: &'a DynamicTags) -> Self {
        Self {
            tags,
            dynamic: Some(dynamic),
        }
    }
}
impl ClientPacket for CUpdateTagsPlay<'_> {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if version < &JavaMinecraftVersion::V_1_13 {
            return Ok(());
        }
        if version < &JavaMinecraftVersion::V_1_17 {
            // 1.13 to 1.16.5 fixed category format without registry identifier strings:
            // 1.13 - 1.13.2: 3 categories (Block, Item, Fluid)
            // 1.14 - 1.16.5: 4 categories (Block, Item, Fluid, EntityType)
            // Dynamic (datapack) tags are only merged in the modern format.
            let categories = if version < &JavaMinecraftVersion::V_1_14 {
                &[RegistryKey::Block, RegistryKey::Item, RegistryKey::Fluid][..]
            } else {
                &[
                    RegistryKey::Block,
                    RegistryKey::Item,
                    RegistryKey::Fluid,
                    RegistryKey::EntityType,
                ][..]
            };
            for &key in categories {
                let Some(values) = get_registry_key_tags(*version, key) else {
                    write.write_var_int(&VarInt::from(0))?;
                    continue;
                };
                write.write_var_int(&VarInt(values.len() as i32))?;
                for (tag_name, tag_val) in values.entries() {
                    write.write_string_bounded(tag_name, u16::MAX as usize)?;
                    write.write_list(tag_val.1, |p, &id| p.write_var_int(&VarInt::from(id)))?;
                }
            }
            return Ok(());
        }
        let valid_keys: Vec<_> = self
            .tags
            .iter()
            .copied()
            .filter(|key| key.is_valid_for_version(*version))
            .collect();
        write.write_list(&valid_keys, |p, &registry_key| {
            write_registry_tags(p, *version, registry_key, self.dynamic)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION: JavaMinecraftVersion = JavaMinecraftVersion::V_1_21_11;

    fn static_block_tag() -> (&'static str, Vec<u16>) {
        let map = get_registry_key_tags(VERSION, RegistryKey::Block).expect("block tags");
        let (name, tag) = map.entries().next().expect("at least one block tag");
        (name, tag.1.to_vec())
    }

    #[test]
    fn dynamic_tag_extends_static_members() {
        let (name, static_ids) = static_block_tag();
        let extra = 60_000;
        assert!(!static_ids.contains(&extra));
        let dynamic = DynamicTags {
            categories: vec![DynamicTagCategory {
                key: RegistryKey::Block,
                tags: vec![DynamicTag {
                    name: name.to_string(),
                    ids: vec![extra],
                    replace: false,
                }],
            }],
        };
        let entries =
            merged_tag_entries(VERSION, RegistryKey::Block, Some(&dynamic)).expect("merged tags");
        let (_, ids) = entries
            .iter()
            .find(|(entry_name, _)| entry_name == name)
            .expect("tag exists");
        assert!(ids.contains(&extra));
        for id in static_ids {
            assert!(ids.contains(&id));
        }
    }

    #[test]
    fn dynamic_tag_replace_discards_static_members() {
        let (name, _) = static_block_tag();
        let replacement = vec![60_001];
        let dynamic = DynamicTags {
            categories: vec![DynamicTagCategory {
                key: RegistryKey::Block,
                tags: vec![DynamicTag {
                    name: name.to_string(),
                    ids: replacement.clone(),
                    replace: true,
                }],
            }],
        };
        let entries =
            merged_tag_entries(VERSION, RegistryKey::Block, Some(&dynamic)).expect("merged tags");
        let (_, ids) = entries
            .iter()
            .find(|(entry_name, _)| entry_name == name)
            .expect("tag exists");
        assert_eq!(ids, &replacement);
    }

    #[test]
    fn dynamic_only_tag_is_appended() {
        let dynamic = DynamicTags {
            categories: vec![DynamicTagCategory {
                key: RegistryKey::Dialog,
                tags: vec![DynamicTag {
                    name: "custom:only_dynamic".to_string(),
                    ids: vec![7],
                    replace: false,
                }],
            }],
        };
        let entries =
            merged_tag_entries(VERSION, RegistryKey::Dialog, Some(&dynamic)).expect("merged tags");
        assert!(
            entries
                .iter()
                .any(|(name, ids)| { name == "custom:only_dynamic" && ids == &vec![7] })
        );
    }

    #[test]
    fn play_packet_serializes_dynamic_tags() {
        let dynamic = DynamicTags {
            categories: vec![DynamicTagCategory {
                key: RegistryKey::Dialog,
                tags: vec![DynamicTag {
                    name: "minecraft:quick_actions".to_string(),
                    ids: vec![42],
                    replace: false,
                }],
            }],
        };
        let tags = [RegistryKey::Dialog];
        let packet = CUpdateTagsPlay::new_with_dynamic(&tags, &dynamic);
        let mut bytes = Vec::new();
        packet
            .write_packet_data(&mut bytes, &VERSION)
            .expect("serialize update_tags");
        assert!(!bytes.is_empty());
    }
}
