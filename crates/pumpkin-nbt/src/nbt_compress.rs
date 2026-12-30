//! Helpers for reading and writing gzip-compressed NBT data.

use crate::deserializer::{NbtReadHelper, NbtReadHelperJava};
use crate::{COMPOUND_ID, Error, Nbt, NbtCompound};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::io::{Cursor, Read, Seek, Write};

/// Maximum uncompressed size of a saved compound, in bytes.
pub const MAX_COMPOUND_BYTES: u64 = 64 * 1024 * 1024;

/// Reads a gzip-compressed, named NBT compound from a seekable reader.
///
/// Decompressed data is limited to 64 MiB.
pub fn read_gzip_compound_tag(input: impl Read + Seek) -> Result<NbtCompound, Error> {
    read_gzip_compound_tag_with_limit(input, crate::MAX_ARRAY_LENGTH)
}

/// Reads a gzip-compressed, named NBT compound from a seekable reader, rejecting lists and
/// arrays longer than `max_array_length`.
///
/// Decompressed data is limited to 64 MiB.
pub fn read_gzip_compound_tag_with_limit(
    input: impl Read + Seek,
    max_array_length: usize,
) -> Result<NbtCompound, Error> {
    // Read one byte past the cap so an over-cap stream is rejected instead
    // of being silently truncated at the cap.
    let mut decoder = GzDecoder::new(input).take(MAX_COMPOUND_BYTES + 1);
    let mut buf = Vec::new();
    decoder.read_to_end(&mut buf).map_err(Error::Incomplete)?;
    if buf.len() as u64 > MAX_COMPOUND_BYTES {
        return Err(Error::LargeLength(buf.len()));
    }
    let mut reader = NbtReadHelperJava::new(Cursor::new(buf));

    let tag_id = reader.get_u8()?;
    if tag_id != COMPOUND_ID {
        return Err(Error::NoRootCompound(tag_id));
    }
    let _ = reader.get_string()?;
    // On-disk data must end every compound with an explicit end tag; EOF is
    // not a terminator here (unlike the Bedrock network paths).
    NbtCompound::deserialize_content_depth_strict(&mut reader, 0, max_array_length)
}

/// Writes a named NBT compound with gzip compression.
///
/// The root name is written as an empty string.
pub fn write_gzip_compound_tag(compound: NbtCompound, output: impl Write) -> Result<(), Error> {
    let bytes = Nbt::from(compound).try_write()?;
    let mut encoder = GzEncoder::new(output, Compression::default());
    encoder.write_all(&bytes).map_err(Error::Incomplete)?;
    encoder.finish().map_err(Error::Incomplete)?;

    Ok(())
}

/// Serializes a named NBT compound into a gzip-compressed byte vector.
///
/// The root name is written as an empty string.
pub fn write_gzip_compound_tag_to_bytes(compound: NbtCompound) -> Result<Vec<u8>, Error> {
    let mut buffer = Vec::new();
    write_gzip_compound_tag(compound, &mut buffer)?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use crate::{
        Error, NbtCompound,
        nbt_compress::{
            read_gzip_compound_tag, read_gzip_compound_tag_with_limit, write_gzip_compound_tag,
            write_gzip_compound_tag_to_bytes,
        },
        tag::NbtTag,
    };
    use std::fs::File;
    use std::io::Cursor;

    #[test]
    fn gzip_read_write_compound() {
        // Create a test compound
        let mut compound = NbtCompound::new();
        compound.put_byte("byte_value", 123);
        compound.put_short("short_value", 12345);
        compound.put_int("int_value", 1234567);
        compound.put_long("long_value", 123456789);
        compound.put_float("float_value", 123.456);
        compound.put_double("double_value", 123456.789);
        compound.put("bool_value", true);
        compound.put("string_value", NbtTag::String("test string".into()));

        // Create a nested compound
        let mut nested = NbtCompound::new();
        nested.put_int("nested_int", 42);
        compound.put_compound("nested_compound", nested);

        // Write to GZip using streaming
        let mut buffer = Vec::new();
        write_gzip_compound_tag(compound, &mut buffer).expect("Failed to compress compound");

        // Read from GZip using streaming
        let read_compound =
            read_gzip_compound_tag(Cursor::new(&buffer)).expect("Failed to decompress compound");

        // Verify values
        assert_eq!(read_compound.get_byte("byte_value"), Some(123));
        assert_eq!(read_compound.get_short("short_value"), Some(12345));
        assert_eq!(read_compound.get_int("int_value"), Some(1234567));
        assert_eq!(read_compound.get_long("long_value"), Some(123456789));
        assert_eq!(read_compound.get_float("float_value"), Some(123.456));
        assert_eq!(read_compound.get_double("double_value"), Some(123456.789));
        assert_eq!(read_compound.get_bool("bool_value"), Some(true));
        assert_eq!(
            read_compound.get_string("string_value"),
            Some("test string")
        );

        // Verify nested compound
        if let Some(nested) = read_compound.get_compound("nested_compound") {
            assert_eq!(nested.get_int("nested_int"), Some(42));
        } else {
            panic!("Failed to retrieve nested compound");
        }
    }

    #[test]
    fn gzip_convenience_methods() {
        // Create a test compound
        let mut compound = NbtCompound::new();
        compound.put_int("test_value", 12345);

        // Test convenience method for writing
        let buffer =
            write_gzip_compound_tag_to_bytes(compound).expect("Failed to compress compound");

        // Test streaming read from the buffer
        let read_compound =
            read_gzip_compound_tag(Cursor::new(buffer)).expect("Failed to decompress compound");

        assert_eq!(read_compound.get_int("test_value"), Some(12345));
    }

    #[test]
    fn gzip_rejects_oversized_modified_utf8() {
        let mut child = NbtCompound::new();
        child.put_string("text", "\0".repeat(32_768));
        let mut root = NbtCompound::new();
        root.put_compound("child", child);
        assert!(matches!(
            write_gzip_compound_tag_to_bytes(root),
            Err(crate::Error::LargeLength(65_536))
        ));
    }

    #[test]
    fn gzip_empty_compound() {
        let compound = NbtCompound::new();
        let mut buffer = Vec::new();
        write_gzip_compound_tag(compound, &mut buffer).expect("Failed to compress empty compound");
        let read_compound = read_gzip_compound_tag(Cursor::new(buffer))
            .expect("Failed to decompress empty compound");

        assert_eq!(read_compound.child_tags.len(), 0);
    }

    #[test]
    fn gzip_large_compound() {
        let mut compound = NbtCompound::new();

        // Add 1000 integer entries
        for i in 0..1000 {
            compound.put_int(&format!("value_{i}"), i);
        }

        let mut buffer = Vec::new();
        write_gzip_compound_tag(compound, &mut buffer).expect("Failed to compress large compound");
        let read_compound = read_gzip_compound_tag(Cursor::new(buffer))
            .expect("Failed to decompress large compound");

        assert_eq!(read_compound.child_tags.len(), 1000);

        // Verify a few entries
        assert_eq!(read_compound.get_int("value_0"), Some(0));
        assert_eq!(read_compound.get_int("value_500"), Some(500));
        assert_eq!(read_compound.get_int("value_999"), Some(999));
    }

    #[test]
    fn direct_file_io() {
        use tempfile::tempdir;

        let temp_dir = tempdir().expect("Failed to create temporary directory");
        let file_path = temp_dir.path().join("test_compound.dat");

        let mut compound = NbtCompound::new();
        compound.put_int("test_value", 42);

        let file = File::create(&file_path).expect("Failed to create temp file");
        write_gzip_compound_tag(compound, file).expect("Failed to write compound to file");

        let file = File::open(&file_path).expect("Failed to open temp file");
        let read_compound =
            read_gzip_compound_tag(file).expect("Failed to read compound from file");

        assert_eq!(read_compound.get_int("test_value"), Some(42));
    }

    #[test]
    fn gzip_read_with_limit_allows_list_over_default_cap() {
        let mut compound = NbtCompound::new();
        compound.put_list("data", vec![NbtTag::Byte(0); 600_001]);
        let buffer =
            write_gzip_compound_tag_to_bytes(compound).expect("Failed to compress compound");

        // Without the raised limit the read fails at the default cap; this is the
        // regression this test guards against when the limit is dropped.
        let err = read_gzip_compound_tag(Cursor::new(&buffer))
            .expect_err("list over the default cap must be rejected");
        assert!(matches!(err, Error::LargeLength(600_001)), "{err:?}");

        let read_compound = read_gzip_compound_tag_with_limit(Cursor::new(&buffer), 8_388_608)
            .expect("list within the raised limit must be accepted");
        assert_eq!(
            read_compound.get_list("data").map(<[_]>::len),
            Some(600_001)
        );
    }

    fn gzip_bytes(data: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).expect("gzip write");
        encoder.finish().expect("gzip finish")
    }

    #[test]
    fn gzip_rejects_decompressed_over_64_mib() {
        use std::io::Write as _;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let chunk = [0u8; 1024 * 1024];
        for _ in 0..64 {
            encoder.write_all(&chunk).expect("gzip write");
        }
        encoder.write_all(&[0]).expect("gzip write");
        let buffer = encoder.finish().expect("gzip finish");

        let err = read_gzip_compound_tag(Cursor::new(&buffer))
            .expect_err("decompressed data over 64 MiB must be rejected");
        assert!(matches!(err, Error::LargeLength(_)), "{err:?}");
    }

    #[test]
    fn gzip_rejects_truncated_compound_list() {
        // Root compound with a list of 16 compounds but no element bytes:
        // EOF must not fabricate empty compounds.
        #[rustfmt::skip]
        let payload = [0x0a, 0x00, 0x00, 0x09, 0x00, 0x01, b'x', 0x0a, 0x00, 0x00, 0x00, 0x10];
        let buffer = gzip_bytes(&payload);
        assert!(
            read_gzip_compound_tag_with_limit(Cursor::new(&buffer), 8_388_608).is_err(),
            "truncated compound list must be rejected"
        );
    }
}
