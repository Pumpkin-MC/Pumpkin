use crate::java::client::play::{DynamicTags, write_registry_tags};
use crate::{ClientPacket, WritingError, ser::NetworkWriteExt};
use pumpkin_data::{packet::clientbound::config::UPDATE_TAGS, tag::RegistryKey};
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;
use std::io::Write;
#[java_packet(UPDATE_TAGS)]
pub struct CUpdateTags<'a> {
    pub tags: &'a [pumpkin_data::tag::RegistryKey],
    pub dynamic: Option<&'a DynamicTags>,
}
impl<'a> CUpdateTags<'a> {
    #[must_use]
    pub const fn new(tags: &'a [RegistryKey]) -> Self {
        Self {
            tags,
            dynamic: None,
        }
    }

    /// Like [`Self::new`], but merges datapack tag entries (e.g. the
    /// `minecraft:quick_actions` dialog tag) on top of the static vanilla data.
    #[must_use]
    pub const fn new_with_dynamic(tags: &'a [RegistryKey], dynamic: &'a DynamicTags) -> Self {
        Self {
            tags,
            dynamic: Some(dynamic),
        }
    }
}
impl ClientPacket for CUpdateTags<'_> {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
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
