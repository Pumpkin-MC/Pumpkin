use pumpkin_protocol::codec::bit_set::BitSet;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CLightUpdate, LightData};
use pumpkin_protocol::ser::WritingError;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::chunk::format::LightContainer;
use pumpkin_world::chunk::{ChunkData, ChunkLight};
use std::io::Write;

pub trait ChunkLightExt {
    fn from_chunk(chunk: &ChunkData, has_skylight: bool) -> Result<Self, WritingError>
    where
        Self: Sized;
}

impl ChunkLightExt for CLightUpdate {
    fn from_chunk(chunk: &ChunkData, has_skylight: bool) -> Result<Self, WritingError> {
        let light_data = light_data_from_chunk(chunk, has_skylight)?;
        Ok(Self {
            chunk_x: VarInt(chunk.x),
            chunk_z: VarInt(chunk.z),
            light_data,
        })
    }
}

pub fn light_data_from_chunk(
    chunk: &ChunkData,
    has_skylight: bool,
) -> Result<LightData, WritingError> {
    let light = chunk
        .light_engine
        .lock()
        .map_err(|_| WritingError::Message("light_engine lock poisoned".into()))?;
    Ok(light_data(&light, has_skylight))
}

/// Chunk packets can write the light arrays directly while the light engine is locked.
pub(super) fn write_chunk_light(
    chunk: &ChunkData,
    has_skylight: bool,
    write: &mut impl Write,
    version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    let light = chunk
        .light_engine
        .lock()
        .map_err(|_| WritingError::Message("light_engine lock poisoned".into()))?;
    light_data::<&[u8]>(&light, has_skylight).write(write, &version)
}

// Standalone updates own their arrays. Chunk packets borrow them for the duration of the write.
fn light_data<'a, A: From<&'a [u8]>>(light: &'a ChunkLight, has_skylight: bool) -> LightData<A> {
    let sky = sky_light_masks(&light.sky_light, has_skylight);
    let block = block_light_masks(&light.block_light);
    LightData {
        trust_edges: true,
        sky_light_mask: sky.mask,
        block_light_mask: block.mask,
        empty_sky_light_mask: sky.empty_mask,
        empty_block_light_mask: block.empty_mask,
        sky_light_arrays: sky.arrays.into_iter().map(A::from).collect(),
        block_light_arrays: block.arrays.into_iter().map(A::from).collect(),
    }
}

/// One light layer as the packet carries it. Bit 0 is the section below the world, bit `n + 1`
/// the one above it.
#[derive(Default)]
struct LayerMasks<'a> {
    mask: BitSet,
    empty_mask: BitSet,
    arrays: Vec<&'a [u8]>,
}

impl<'a> LayerMasks<'a> {
    fn data(&mut self, bit: usize, data: &'a [u8]) {
        self.mask.set_bit(bit, true);
        self.arrays.push(data);
    }

    fn empty(&mut self, bit: usize) {
        self.empty_mask.set_bit(bit, true);
    }

    /// The client turns an empty-mask bit into `new DataLayer()`, which reads 0 everywhere, so
    /// only an all-dark section may go there (vanilla `DataLayer::isEmpty`). A uniform nonzero
    /// section needs a real array.
    fn section(&mut self, bit: usize, container: &'a LightContainer) {
        match container {
            LightContainer::Full(data) => self.data(bit, data),
            LightContainer::Empty(0) => self.empty(bit),
            LightContainer::Empty(level) => self.data(bit, filled_array(*level)),
        }
    }
}

fn filled_array(level: u8) -> &'static [u8] {
    // Each byte holds two identical four-bit light levels.
    static UNIFORM: [[u8; LightContainer::ARRAY_SIZE]; 16] = {
        let mut arrays = [[0; LightContainer::ARRAY_SIZE]; 16];
        let mut i = 0;
        while i < arrays.len() {
            arrays[i] = [i as u8 * 0x11; LightContainer::ARRAY_SIZE];
            i += 1;
        }
        arrays
    };
    &UNIFORM[usize::from(level)]
}

/// Sky light the way vanilla 26.4 sends it. The client's `SkyLightSectionStorage::getLightValue`
/// answers 15 for every section above the highest one it holds a layer for, so open sky above the
/// terrain is left out entirely. Only the first open section is sent, as a full array of 15s:
/// vanilla keeps a layer for the neighbour of the top non-empty section, created as
/// `new DataLayer(15)`.
fn sky_light_masks(sky: &[LightContainer], has_skylight: bool) -> LayerMasks<'_> {
    let mut out = LayerMasks::default();
    if !has_skylight {
        return out;
    }
    let Some(top) = sky
        .iter()
        .rposition(|container| !matches!(container, LightContainer::Empty(15)))
    else {
        // Open sky all the way down: with no layer at all the client reads 15 everywhere.
        return out;
    };

    out.empty(0);
    for (index, container) in sky[..=top].iter().enumerate() {
        out.section(index + 1, container);
    }
    // The first open section. Never the one above the world: the client creates that one at 15
    // itself, and an all-dark column (`lighting = "dark"`) must not get a lit layer there.
    if top + 1 < sky.len() {
        out.data(top + 2, filled_array(15));
    }
    out
}

/// Block light: the client reads absent and empty sections alike as 0.
fn block_light_masks(block: &[LightContainer]) -> LayerMasks<'_> {
    let mut out = LayerMasks::default();
    out.empty(0);
    for (index, container) in block.iter().enumerate() {
        out.section(index + 1, container);
    }
    out.empty(block.len() + 1);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(f: impl Fn(usize) -> LightContainer) -> Vec<LightContainer> {
        (0..24).map(f).collect()
    }

    #[test]
    fn open_sky_is_never_sent_as_empty() {
        // Dark below, a shaded surface section, then open sky.
        let sky = column(|i| match i {
            0..=3 => LightContainer::Empty(0),
            4 => LightContainer::new_filled(7),
            _ => LightContainer::Empty(15),
        });
        let masks = sky_light_masks(&sky, true);

        // Bit 0 and the four dark sections are empty; nothing above the surface is.
        assert_eq!(masks.empty_mask.as_u64(), 0b1_1111);
        // The surface section and the first open one carry arrays; the rest is left to the client.
        assert_eq!(masks.mask.as_u64(), 1 << 5 | 1 << 6);
        assert_eq!(masks.arrays.len(), 2);
        assert!(masks.arrays[1].iter().all(|&b| b == 0xFF));
        assert_eq!(masks.mask.as_u64() & masks.empty_mask.as_u64(), 0);
    }

    #[test]
    fn uniform_lit_section_below_terrain_gets_an_array() {
        let sky = column(|i| match i {
            2 => LightContainer::new_filled(3),
            _ => LightContainer::Empty(15),
        });
        let masks = sky_light_masks(&sky, true);
        assert_eq!(masks.empty_mask.as_u64(), 1);
        assert_eq!(masks.mask.as_u64(), 0b1_1110);
        assert!(masks.arrays[0].iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn terrain_at_build_limit_sends_nothing_above_world() {
        let sky = column(|_| LightContainer::new_filled(15));
        let masks = sky_light_masks(&sky, true);
        assert_eq!(masks.mask.as_u64(), ((1 << 24) - 1) << 1);
        assert_eq!(masks.arrays.len(), 24);
    }

    #[test]
    fn dark_column_gets_no_lit_layer_above_world() {
        let sky = column(|_| LightContainer::Empty(0));
        let masks = sky_light_masks(&sky, true);
        assert_eq!(masks.mask.as_u64(), 0);
        assert_eq!(masks.empty_mask.as_u64(), (1 << 25) - 1);
    }

    #[test]
    fn fully_open_column_sends_no_sky() {
        let sky = column(|_| LightContainer::Empty(15));
        let masks = sky_light_masks(&sky, true);
        assert_eq!((masks.mask.as_u64(), masks.empty_mask.as_u64()), (0, 0));
        assert!(masks.arrays.is_empty());
    }

    #[test]
    fn uniform_block_light_is_not_zeroed() {
        let block = column(|i| match i {
            1 => LightContainer::Empty(9),
            _ => LightContainer::Empty(0),
        });
        let masks = block_light_masks(&block);
        assert_eq!(masks.mask.as_u64(), 1 << 2);
        assert_eq!(masks.empty_mask.as_u64(), ((1u64 << 26) - 1) & !(1 << 2));
        assert!(masks.arrays[0].iter().all(|&b| b == 0x99));
    }

    #[test]
    fn chunk_light_matches_update_with_and_without_skylight()
    -> Result<(), Box<dyn std::error::Error>> {
        let chunk = ChunkData::empty(0, 0);
        let mut light = chunk.light_engine.lock().unwrap();
        // Dark up to the last section, which is open: its array is bit 64, in the second mask word.
        let mut sky = vec![LightContainer::Empty(0); 64];
        sky[63] = LightContainer::Empty(15);
        light.sky_light = sky.into_boxed_slice();
        light.block_light =
            vec![LightContainer::new_filled(6), LightContainer::Empty(9)].into_boxed_slice();
        drop(light);
        let version = JavaMinecraftVersion::V_26_4;
        for has_skylight in [false, true] {
            let mut bytes = Vec::new();
            write_chunk_light(&chunk, has_skylight, &mut bytes, version)?;
            // 26.4 bitsets are length-prefixed little-endian bytes.
            if has_skylight {
                assert!(bytes.starts_with(&[9, 0, 0, 0, 0, 0, 0, 0, 0, 1]));
            } else {
                // No sky masks or arrays, block data in sections 1 and 2.
                assert!(bytes.starts_with(&[0, 1, 0b110, 0, 1, 0b1001, 0, 2]));
            }
            let mut input = bytes.as_slice();
            let data = LightData::read(&mut input, &version)?;
            assert!(input.is_empty());
            assert_eq!(data.sky_light_mask.get_bit(64), has_skylight);
            assert_eq!(data.empty_sky_light_mask.get_bit(63), has_skylight);
            assert_eq!(data.sky_light_arrays.len(), usize::from(has_skylight));
            assert_eq!(data.block_light_arrays[0], [0x66; 2048]);
            assert_eq!(data.block_light_arrays[1], [0x99; 2048]);
            let mut update = Vec::new();
            light_data_from_chunk(&chunk, has_skylight)?.write(&mut update, &version)?;
            assert_eq!(bytes, update);
        }
        Ok(())
    }
}
