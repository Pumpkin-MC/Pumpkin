use crate::Result;
use serde::Deserialize;

/// `TagFile`, whose record codec ignores fields it does not know, as NeoForge's `remove`.
#[derive(Deserialize)]
pub struct TagDefinition {
    #[serde(skip)]
    pub name: String,
    #[serde(default)]
    replace: bool,
    pub values: Vec<TagEntry>,
    /// Fabric API's removals: after the file's entries, each removes its id or its tag's
    /// members from what the tag has, and none is required.
    #[serde(rename = "fabric:remove", default)]
    pub remove: Vec<TagEntry>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum TagEntry {
    Id(String),
    Entry {
        id: String,
        #[serde(default = "required")]
        required: bool,
    },
}

const fn required() -> bool {
    true
}

impl TagDefinition {
    /// Leaves out the members the running Minecraft does not have, as another version's names.
    pub(super) fn optional(&mut self) {
        for entry in &mut self.values {
            *entry = TagEntry::Entry { id: entry.parts().0.to_owned(), required: false };
        }
    }
}

impl TagEntry {
    pub fn parts(&self) -> (&str, bool) {
        match self {
            Self::Id(id) => (id, true),
            Self::Entry { id, required } => (id, *required),
        }
    }
}

fn namespace_char(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.')
}

fn valid_path(path: &str) -> bool {
    path.split('/').all(|part| {
        !part.is_empty() && !matches!(part, "." | "..") && part.bytes().all(namespace_char)
    })
}

pub(super) fn biome_tag_name(path: &str) -> Option<(&str, &str)> {
    worldgen_resource_name(path, "tags/worldgen/biome/")
}

pub(super) fn block_tag_name(path: &str) -> Option<(&str, &str)> {
    worldgen_resource_name(path, "tags/block/")
}

pub(super) fn worldgen_resource_name<'a>(
    path: &'a str,
    prefix: &str,
) -> Option<(&'a str, &'a str)> {
    resource_name(path, prefix, ".json")
}

pub(super) fn resource_name<'a>(
    path: &'a str,
    prefix: &str,
    extension: &str,
) -> Option<(&'a str, &'a str)> {
    let (namespace, path) = path.strip_prefix("data/")?.split_once('/')?;
    let name = path.strip_prefix(prefix)?.strip_suffix(extension)?;
    (!namespace.is_empty() && namespace.bytes().all(namespace_char) && valid_path(name))
        .then_some((namespace, name))
}

pub(super) fn valid_resource_id(id: &str) -> bool {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    !namespace.is_empty() && namespace.bytes().all(namespace_char) && valid_path(path)
}

impl TagDefinition {
    /// A tag that adds `members` to `name`, as Filament's tag loader mixin does.
    #[must_use]
    pub fn appending(name: String, members: Vec<String>) -> Self {
        Self {
            name,
            replace: false,
            values: members.into_iter().map(TagEntry::Id).collect(),
            remove: Vec::new(),
        }
    }

    pub(super) fn set_name(&mut self, name: String, registry: &str) -> Result<()> {
        // Only the biome tags' resolver applies the removals.
        if !self.remove.is_empty() && registry != "biomas" {
            return Err(format!("fabric:remove fuera del contrato de etiquetas de {registry}").into());
        }
        // A pack's own tag has nothing earlier to replace, so `replace` only matters for
        // vanilla tags.
        // shortcut: two packs defining the same own tag with `replace` would need pack order.
        if self.replace && name.starts_with("minecraft:") {
            return Err(
                format!("replace: true fuera del contrato de etiquetas de {registry}").into(),
            );
        }
        for value in self.values.iter().chain(&self.remove) {
            let (id, _) = value.parts();
            let id = id.strip_prefix('#').unwrap_or(id);
            if !valid_resource_id(id) {
                return Err(format!("identificador de etiqueta o miembro inválido {id:?}").into());
            }
        }
        self.name = name;
        Ok(())
    }
}
