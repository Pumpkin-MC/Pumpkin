//! Reading of vanilla structure template files, shared by every structure generator.

use std::{io::Cursor, path::Path};

use pumpkin_nbt::{compound::NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag};

use crate::assets::read_file;

/// A structure template file.
pub struct TemplateNbt(NbtCompound);

/// A block of a structure template.
pub struct TemplateBlock<'a> {
    pub pos: [i32; 3],
    /// Index into the palette.
    pub state: usize,
    pub nbt: Option<&'a NbtCompound>,
}

impl TemplateNbt {
    pub fn read(path: &Path) -> Self {
        let compound = read_gzip_compound_tag(Cursor::new(read_file(path)))
            .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()));
        Self(compound)
    }

    pub fn size(&self) -> [i32; 3] {
        int_triple(&self.0, "size")
    }

    pub fn author(&self) -> &str {
        self.0.get_string("author").unwrap_or("?")
    }

    /// Every palette of the template. Most templates have exactly one.
    pub fn palettes(&self) -> Vec<Vec<&NbtCompound>> {
        if let Some(palettes) = self.0.get_list("palettes") {
            palettes
                .iter()
                .map(|palette| match palette {
                    NbtTag::List(entries) => compounds(entries).collect(),
                    other => panic!("unexpected structure palette {other:?}"),
                })
                .collect()
        } else {
            let palette = self
                .0
                .get_list("palette")
                .expect("structure has no palette");
            vec![compounds(palette).collect()]
        }
    }

    pub fn blocks(&self) -> impl Iterator<Item = TemplateBlock<'_>> {
        self.compounds("blocks").map(|block| TemplateBlock {
            pos: int_triple(block, "pos"),
            state: block
                .get_int("state")
                .and_then(|state| state.try_into().ok())
                .expect("structure block without a valid state"),
            nbt: block.get_compound("nbt"),
        })
    }

    pub fn entities(&self) -> impl Iterator<Item = &NbtCompound> {
        self.compounds("entities")
    }

    fn compounds(&self, name: &str) -> impl Iterator<Item = &NbtCompound> {
        compounds(self.0.get_list(name).unwrap_or_default())
    }
}

fn compounds(list: &[NbtTag]) -> impl Iterator<Item = &NbtCompound> {
    list.iter().map(|tag| match tag {
        NbtTag::Compound(compound) => compound,
        other => panic!("expected a compound in a structure file, found {other:?}"),
    })
}

pub fn int_triple(compound: &NbtCompound, name: &str) -> [i32; 3] {
    triple(compound, name, NbtTag::extract_int)
}

pub fn double_triple(compound: &NbtCompound, name: &str) -> [f64; 3] {
    triple(compound, name, NbtTag::extract_double)
}

fn triple<T>(compound: &NbtCompound, name: &str, extract: impl Fn(&NbtTag) -> Option<T>) -> [T; 3] {
    compound
        .get_list(name)
        .and_then(|list| {
            list.iter()
                .map(extract)
                .collect::<Option<Vec<T>>>()?
                .try_into()
                .ok()
        })
        .unwrap_or_else(|| panic!("structure has no valid {name}"))
}

/// The block id and state properties of a palette entry. The keys were renamed in 26.x, and
/// the unit-test packs still contain both spellings.
pub fn palette_entry(entry: &NbtCompound) -> (&str, Option<&NbtCompound>) {
    let id = entry
        .get_string("id")
        .or_else(|| entry.get_string("Name"))
        .expect("structure palette entry without a block id");
    let properties = entry
        .get_compound("properties")
        .or_else(|| entry.get_compound("Properties"));
    (id, properties)
}
