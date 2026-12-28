use super::{Event, Writeback};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use wit_encoder::Type as Wit;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum FieldDefault {
    #[serde(rename = "Block::AIR")]
    Air,
    #[serde(rename = "Block::WATER")]
    Water,
    #[serde(rename = "Block::SNOW")]
    Snow,
    #[serde(rename = "Block::ICE")]
    Ice,
    #[serde(rename = "Block::FIRE")]
    Fire,
    #[serde(rename = "None")]
    None,
    #[serde(rename = "DyeColor::White")]
    White,
}

#[derive(Debug, Serialize)]
pub struct ResolvedEvent<'a> {
    pub core: &'a Event,
    pub case: String,
    pub record: String,
    pub fields: Vec<WireField<'a>>,
    pub extensions: Vec<Extension<'a>>,
    // The existing host reconstructs some fields from constants, even on a full replace.
    pub defaults: BTreeMap<&'a str, FieldDefault>,
}

/// A record of fields added after the event was published, read and written on its own.
#[derive(Debug, Serialize)]
pub struct Extension<'a> {
    pub name: String,
    pub fields: Vec<WireField<'a>>,
}

#[derive(Debug, Serialize)]
pub struct WireField<'a> {
    pub name: String,
    pub ty: Wit,
    pub docs: Option<&'a str>,
    pub conversion: Conversion,
    pub sources: Vec<&'a str>,
    pub writable: bool,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Conversion {
    Direct,
    OwnedResource,
    SharedItemStack,
    BlockPosition,
    /// A host type registered through `#[api(import)]`, converted with `From` both ways.
    Registered,
    Record,
    /// A record or variant that owns heap data. The host implements `From` both ways.
    OwnedValue,
    Position,
    // The dialog adapter owns the nested text and item handles.
    Dialog,
    Text,
    SocketAddress,
    DebugName,
    BlockName,
    EntityType,
    Bytes,
    NarrowU32,
    BlockStateId,
    EntityId,
    PlayerWorldEntityId,
    EntityWorld,
    EnchantmentValue,
    RawPacket,
    ChunkX,
    ChunkZ,
    EnchantmentOffers,
    ServerboundPacket,
    ClientboundPacket,
    Option(Box<Self>),
    List(Box<Self>),
    Tuple(Vec<Self>),
}

impl<'a> ResolvedEvent<'a> {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut seen = HashSet::new();
        for field in self
            .fields
            .iter()
            .chain(self.extensions.iter().flat_map(|e| &e.fields))
        {
            if !seen.insert(&field.name) {
                return Err(format!("duplicate WIT field {}", field.name));
            }
            for source in &field.sources {
                if !self.core.fields.iter().any(|f| f.name == *source) {
                    return Err(format!("missing source {source} for {}", field.name));
                }
            }
        }
        for field in &self.core.fields {
            let source = field.name.as_str();
            if !self.defaults.contains_key(source)
                && !self.fields.iter().any(|f| f.sources.contains(&source))
                && !self
                    .extensions
                    .iter()
                    .any(|e| e.fields.iter().any(|f| f.sources.contains(&source)))
            {
                return Err(format!("unmapped core field {source}"));
            }
        }
        if let Writeback::Only(fields) = &self.core.writeback {
            for field in fields {
                if !self
                    .fields
                    .iter()
                    .any(|f| f.writable && f.sources.contains(&field.as_str()))
                {
                    return Err(format!("invalid writeback field {field}"));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn push(
        &mut self,
        name: String,
        ty: Wit,
        conversion: Conversion,
        sources: Vec<&'a str>,
    ) {
        let field = self.wire_field(name, ty, conversion, sources);
        self.fields.push(field);
    }

    pub(crate) fn push_extension(
        &mut self,
        extension: &str,
        name: String,
        ty: Wit,
        conversion: Conversion,
        sources: Vec<&'a str>,
    ) -> Result<(), String> {
        let mut field = self.wire_field(name, ty, conversion, sources);
        let is_read_only = self.core.fields.iter().any(|source| {
            source.read_only_extension && field.sources.contains(&source.name.as_str())
        });
        field.writable = !is_read_only
            && field
                .sources
                .iter()
                .all(|s| !self.defaults.contains_key(*s));
        match self.extensions.iter_mut().find(|e| e.name == extension) {
            Some(group) => group.fields.push(field),
            None => self.extensions.push(Extension {
                name: extension.to_owned(),
                fields: vec![field],
            }),
        }
        Ok(())
    }

    fn wire_field(
        &self,
        name: String,
        ty: Wit,
        conversion: Conversion,
        sources: Vec<&'a str>,
    ) -> WireField<'a> {
        let writable = match &self.core.writeback {
            Writeback::Replace => sources.iter().all(|s| !self.defaults.contains_key(s)),
            Writeback::Only(fields) => sources
                .iter()
                .all(|s| fields.iter().any(|field| field == s)),
        };
        // A projection such as chunk -> (chunk-x, chunk-z) needs its own description.
        let docs = match sources.as_slice() {
            [_] if matches!(
                conversion,
                Conversion::ChunkX | Conversion::ChunkZ | Conversion::EntityWorld
            ) =>
            {
                None
            }
            [source] => self
                .core
                .fields
                .iter()
                .find(|f| f.name == *source)
                .and_then(|f| f.docs.as_deref()),
            _ => None,
        };
        WireField {
            docs,
            name,
            ty,
            conversion,
            sources,
            writable,
        }
    }
}
