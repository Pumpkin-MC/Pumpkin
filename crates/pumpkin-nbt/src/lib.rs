//! Reading, writing, and manipulating Minecraft's Named Binary Tag (NBT) data.
//!
//! The crate supports the standard Java Edition representation, unnamed network
//! NBT, fixed-width and network Bedrock NBT, and gzip-compressed NBT.
//! Data is handled directly via [`Nbt`], [`NbtCompound`], and [`tag::NbtTag`].

#![deny(clippy::unwrap_used)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    io::{self, Write},
    ops::Deref,
};

use bytes::Bytes;
use deserializer::NbtReadHelper;
use serializer::{
    NbtWriteHelper, NbtWriteHelperBedrockLe, NbtWriteHelperBedrockNetwork, NbtWriteHelperJava,
};
use thiserror::Error;

/// CESU-8 string conversion helpers.
pub mod cesu8;
/// Compound-tag storage and construction helpers.
pub mod compound;
/// Low-level NBT deserialization support.
pub mod deserializer;
mod init;
/// Reading and writing gzip-compressed NBT.
pub mod nbt_compress;
/// Integration with Pumpkin's dynamic codec operations.
pub mod nbt_ops;
/// Low-level NBT serialization support.
pub mod serializer;
/// The individual NBT tag types.
pub mod tag;

pub use compound::NbtCompound;
pub use init::{NbtCompoundInit, NbtInit, NbtTagInit};

// This NBT crate is inspired from CrabNBT

/// Numeric identifier for an end tag.
pub const END_ID: u8 = 0x00;
/// Numeric identifier for a byte tag.
pub const BYTE_ID: u8 = 0x01;
/// Numeric identifier for a short tag.
pub const SHORT_ID: u8 = 0x02;
/// Numeric identifier for an integer tag.
pub const INT_ID: u8 = 0x03;
/// Numeric identifier for a long tag.
pub const LONG_ID: u8 = 0x04;
/// Numeric identifier for a float tag.
pub const FLOAT_ID: u8 = 0x05;
/// Numeric identifier for a double tag.
pub const DOUBLE_ID: u8 = 0x06;
/// Numeric identifier for a byte-array tag.
pub const BYTE_ARRAY_ID: u8 = 0x07;
/// Numeric identifier for a string tag.
pub const STRING_ID: u8 = 0x08;
/// Numeric identifier for a list tag.
pub const LIST_ID: u8 = 0x09;
/// Numeric identifier for a compound tag.
pub const COMPOUND_ID: u8 = 0x0A;
/// Numeric identifier for an integer-array tag.
pub const INT_ARRAY_ID: u8 = 0x0B;
/// Numeric identifier for a long-array tag.
pub const LONG_ARRAY_ID: u8 = 0x0C;

/// Maximum number of elements accepted when decoding a list or array.
pub const MAX_ARRAY_LENGTH: usize = 512_000;
/// Maximum nesting depth allowed when decoding NBT compound or list tags.
pub const MAX_NBT_DEPTH: usize = 512;

/// Errors produced while reading, writing, or converting NBT data.
#[derive(Error, Debug)]
pub enum Error {
    /// The root tag was not a compound tag and contains the reported tag ID.
    #[error("The root tag of the NBT file is not a compound tag. Received tag id: {0}")]
    NoRootCompound(u8),
    /// A tag ID not defined by the NBT format was encountered.
    #[error("Encountered an unknown NBT tag id: {0}.")]
    UnknownTagId(u8),
    /// A Java CESU-8 string could not be decoded.
    #[error("Failed to Cesu 8 Decode")]
    Cesu8DecodingError,
    /// A string could not be decoded as UTF-8.
    #[error("Failed to UTF-8 Decode")]
    Utf8DecodingError,
    /// Serde reported an invalid value or serializer state.
    #[error("Serde error: {0}")]
    SerdeError(String),
    /// The requested Rust type has no NBT representation.
    #[error("NBT doesn't support this type: {0}")]
    UnsupportedType(String),
    /// The underlying reader or writer returned an I/O error.
    #[error("NBT reading was cut short: {0}")]
    Incomplete(io::Error),
    /// A list or array declared a negative element count.
    #[error("Negative list length: {0}")]
    NegativeLength(i32),
    /// A string, list, or array exceeded the supported length.
    #[error("Length too large: {0}")]
    LargeLength(usize),
    /// A Bedrock variable-length integer exceeded its maximum encoded size.
    #[error("Failed to decode varint - value too large")]
    VarIntTooLarge,
    /// A Bedrock variable-length long exceeded its maximum encoded size.
    #[error("Failed to decode varlong - value too large")]
    VarLongTooLarge,
    /// NBT nesting depth exceeded the maximum allowed limit.
    #[error("NBT depth exceeded maximum allowed limit")]
    MaxDepthExceeded,
    /// A list tag specified an invalid element tag type.
    #[error("Invalid element tag type for list: {0}")]
    InvalidListTag(u8),
}

/// A complete NBT document containing a named root compound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nbt {
    /// Name stored alongside the root compound.
    pub name: String,
    /// Root compound containing the document's tags.
    pub root_tag: NbtCompound,
}

impl Nbt {
    /// Creates a document from a root name and compound.
    #[must_use]
    pub const fn new(name: String, tag: NbtCompound) -> Self {
        Self {
            name,
            root_tag: tag,
        }
    }

    /// Reads a named NBT document from a format-specific reader.
    ///
    /// Returns [`Error::NoRootCompound`] when the first tag is not a compound.
    pub fn read<'a, R: NbtReadHelper<'a>>(reader: &mut R) -> Result<Self, Error> {
        let tag_type_id = reader.get_u8()?;

        if tag_type_id != COMPOUND_ID {
            return Err(Error::NoRootCompound(tag_type_id));
        }

        Ok(Self {
            name: reader.get_string()?.into_owned(),
            root_tag: NbtCompound::deserialize_content(reader)?,
        })
    }

    /// Reads an NBT document that omits the root compound's name.
    ///
    /// The returned document has an empty [`Self::name`].
    pub fn read_unnamed<'a, R: NbtReadHelper<'a>>(reader: &mut R) -> Result<Self, Error> {
        let tag_type_id = reader.get_u8()?;

        if tag_type_id != COMPOUND_ID {
            return Err(Error::NoRootCompound(tag_type_id));
        }

        Ok(Self {
            name: String::new(),
            root_tag: NbtCompound::deserialize_content(reader)?,
        })
    }

    fn write_named(self, writer: &mut impl NbtWriteHelper) -> Result<(), Error> {
        writer.write_u8(COMPOUND_ID)?;
        writer.write_string(&self.name)?;
        self.root_tag.serialize_content(writer)
    }

    /// Serializes a named Java Edition document.
    pub fn try_write(self) -> Result<Bytes, Error> {
        let mut bytes = Vec::new();
        self.write_named(&mut NbtWriteHelperJava::new(&mut bytes))?;
        Ok(bytes.into())
    }

    /// Serializes a named fixed-width little-endian Bedrock document.
    pub fn try_write_bedrock_le(self) -> Result<Bytes, Error> {
        let mut bytes = Vec::new();
        self.write_named(&mut NbtWriteHelperBedrockLe::new(&mut bytes))?;
        Ok(bytes.into())
    }

    /// Serializes a named Bedrock network document.
    pub fn try_write_bedrock_network(self) -> Result<Bytes, Error> {
        let mut bytes = Vec::new();
        self.write_named(&mut NbtWriteHelperBedrockNetwork::new(&mut bytes))?;
        Ok(bytes.into())
    }

    /// Serializes a Java Edition document without the root compound's name.
    pub fn try_write_unnamed(self) -> Result<Bytes, Error> {
        let mut bytes = Vec::new();
        let mut writer = NbtWriteHelperJava::new(&mut bytes);
        writer.write_u8(COMPOUND_ID)?;
        self.root_tag.serialize_content(&mut writer)?;
        Ok(bytes.into())
    }

    /// Returns an empty compound on failure. Use [`Self::try_write`] for persistence.
    #[must_use]
    pub fn write(self) -> Bytes {
        self.try_write().unwrap_or_else(|error| {
            tracing::error!("Failed to serialize Java NBT: {error}");
            Bytes::from_static(&[COMPOUND_ID, 0, 0, END_ID])
        })
    }

    /// Returns an empty compound on failure. Use [`Self::try_write_bedrock_network`] to handle errors.
    #[must_use]
    pub fn write_bedrock_network(self) -> Bytes {
        self.try_write_bedrock_network().unwrap_or_else(|error| {
            tracing::error!("Failed to serialize Bedrock NBT: {error}");
            Bytes::from_static(&[COMPOUND_ID, 0, END_ID])
        })
    }

    /// Returns an empty compound on failure. Use [`Self::try_write_unnamed`] for persistence.
    #[must_use]
    pub fn write_unnamed(self) -> Bytes {
        self.try_write_unnamed().unwrap_or_else(|error| {
            tracing::error!("Failed to serialize unnamed Java NBT: {error}");
            Bytes::from_static(&[COMPOUND_ID, END_ID])
        })
    }

    /// Writes this document in the Java Edition representation.
    pub fn write_to_writer<W: Write>(self, mut writer: W) -> io::Result<()> {
        writer.write_all(&self.try_write().map_err(io::Error::other)?)
    }

    /// Writes this document in the Bedrock network representation.
    pub fn write_to_writer_bedrock_network<W: Write>(self, mut writer: W) -> io::Result<()> {
        writer.write_all(&self.try_write_bedrock_network().map_err(io::Error::other)?)
    }

    /// Writes this document without the root compound's name.
    pub fn write_unnamed_to_writer<W: Write>(self, mut writer: W) -> io::Result<()> {
        writer.write_all(&self.try_write_unnamed().map_err(io::Error::other)?)
    }
}

impl Deref for Nbt {
    type Target = NbtCompound;

    fn deref(&self) -> &Self::Target {
        &self.root_tag
    }
}

impl From<NbtCompound> for Nbt {
    fn from(value: NbtCompound) -> Self {
        Self::new(String::new(), value)
    }
}

impl<T> AsRef<T> for Nbt
where
    T: ?Sized,
    <Self as Deref>::Target: AsRef<T>,
{
    fn as_ref(&self) -> &T {
        self.deref().as_ref()
    }
}

impl AsMut<NbtCompound> for Nbt {
    fn as_mut(&mut self) -> &mut NbtCompound {
        &mut self.root_tag
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::{
        Error, Nbt, NbtCompound,
        deserializer::{NbtReadHelperBedrockLe, NbtReadHelperBedrockNetwork, NbtReadHelperJava},
        tag::NbtTag,
    };

    #[test]
    fn bedrock_le_recipe_output() {
        // Recipe output from assets/bedrock/recipes.json.gz with Type changed to expose byte order.
        let bytes = b"\x0a\0\0\x03\x04\0Type\x04\x03\x02\x01\0";
        let mut reader = NbtReadHelperBedrockLe::new(Cursor::new(bytes.as_slice()));
        let nbt = Nbt::read(&mut reader).unwrap();
        assert_eq!(nbt.get_int("Type"), Some(0x0102_0304));
        assert_eq!(nbt.try_write_bedrock_le().unwrap().as_ref(), bytes);
    }

    #[test]
    fn bedrock_le_preserves_empty_keys_in_compound_lists() {
        let bytes = b"\x0a\0\0\x09\x01\0x\x0a\x01\0\0\0\x03\0\0\x01\0\0\0\0\0";
        let mut entry = NbtCompound::new();
        entry.put_int("", 1);
        let mut root = NbtCompound::new();
        root.put_list("x", vec![NbtTag::Compound(entry)]);
        let expected = Nbt::from(root);
        let mut reader = NbtReadHelperBedrockLe::new(Cursor::new(bytes.as_slice()));
        assert_eq!(Nbt::read(&mut reader).unwrap(), expected);
        assert_eq!(expected.try_write_bedrock_le().unwrap().as_ref(), bytes);
    }

    #[test]
    fn bedrock_le_rejects_mixed_lists() {
        let mut root = NbtCompound::new();
        root.put_list("x", vec![NbtTag::Int(1), NbtTag::Byte(2)]);
        let nbt = Nbt::from(root);
        assert!(matches!(
            nbt.clone().try_write_bedrock_le(),
            Err(Error::InvalidListTag(_))
        ));
        let java = nbt.clone().try_write().unwrap();
        let network = nbt.clone().try_write_bedrock_network().unwrap();
        assert_eq!(
            Nbt::read(&mut NbtReadHelperJava::new(Cursor::new(java.as_ref()))).unwrap(),
            nbt
        );
        assert_eq!(
            Nbt::read(&mut NbtReadHelperBedrockNetwork::new(Cursor::new(
                network.as_ref()
            )))
            .unwrap(),
            nbt
        );
    }

    #[test]
    fn bedrock_le_requires_compound_end() {
        let bytes = b"\x0a\0\0";
        let mut reader = NbtReadHelperBedrockLe::new(Cursor::new(bytes.as_slice()));
        assert!(matches!(Nbt::read(&mut reader), Err(Error::Incomplete(_))));
        let mut payload = NbtReadHelperBedrockLe::new(Cursor::new(b"\x0a\0\0\0".as_slice()));
        assert!(matches!(
            NbtCompound::skip_content(&mut payload),
            Err(Error::Incomplete(_))
        ));
    }

    #[test]
    fn bedrock_le_utf8_byte_length() {
        let name = "a\0🦀";
        let bytes = Nbt::new(name.into(), NbtCompound::new())
            .try_write_bedrock_le()
            .unwrap();
        assert_eq!(bytes.as_ref(), b"\x0a\x06\0a\0\xf0\x9f\xa6\x80\0");
        let mut reader = NbtReadHelperBedrockLe::new(Cursor::new(bytes.as_ref()));
        assert_eq!(Nbt::read(&mut reader).unwrap().name, name);
        let oversized = Nbt::new("é".repeat(32768), NbtCompound::new());
        assert!(matches!(
            oversized.try_write_bedrock_le(),
            Err(Error::LargeLength(65536))
        ));
    }

    #[test]
    fn modified_utf8_limit_and_bedrock_write() {
        // 10_922 4-byte emojis encode to 65_532 Modified UTF-8 bytes.
        let at_limit = format!("{}{}", "\u{1F600}".repeat(10_922), "aaa");
        let mut ok_root = NbtCompound::new();
        ok_root.put_string("text", at_limit.clone());
        let bytes = Nbt::from(ok_root).try_write().unwrap();
        let mut reader = NbtReadHelperJava::new(Cursor::new(bytes.as_ref()));
        assert_eq!(
            Nbt::read(&mut reader).unwrap().get_string("text"),
            Some(at_limit.as_str())
        );

        let mut over_root = NbtCompound::new();
        over_root.put_string("text", format!("{at_limit}a"));
        assert!(matches!(
            Nbt::from(over_root.clone()).try_write(),
            Err(Error::LargeLength(65_536))
        ));
        assert!(matches!(
            Nbt::from(over_root).try_write_unnamed(),
            Err(Error::LargeLength(65_536))
        ));

        let long_bedrock = "x".repeat(70_000);
        let mut bedrock_root = NbtCompound::new();
        bedrock_root.put_string("text", long_bedrock.clone());
        let bedrock_bytes = Nbt::from(bedrock_root).try_write_bedrock_network().unwrap();
        let mut bedrock_reader =
            NbtReadHelperBedrockNetwork::new(Cursor::new(bedrock_bytes.as_ref()));
        assert_eq!(
            Nbt::read(&mut bedrock_reader).unwrap().get_string("text"),
            Some(long_bedrock.as_str())
        );
    }
}
