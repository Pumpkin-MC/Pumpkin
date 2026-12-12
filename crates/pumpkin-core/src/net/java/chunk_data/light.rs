use pumpkin_protocol::codec::bit_set::BitSet;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CLightUpdate, LightData};
use pumpkin_protocol::ser::WritingError;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::chunk::format::LightContainer;

pub trait ChunkLightExt {
    fn from_chunk(chunk: &ChunkData) -> Result<Self, WritingError>
    where
        Self: Sized;
}

impl ChunkLightExt for CLightUpdate {
    fn from_chunk(chunk: &ChunkData) -> Result<Self, WritingError> {
        let light_data = light_data_from_chunk(chunk)?;
        Ok(Self {
            chunk_x: VarInt(chunk.x),
            chunk_z: VarInt(chunk.z),
            light_data,
        })
    }
}

pub fn light_data_from_chunk(chunk: &ChunkData) -> Result<LightData, WritingError> {
    let light_engine = chunk
        .light_engine
        .lock()
        .map_err(|_| WritingError::Message("light_engine lock poisoned".into()))?;
    let sky = sky_light_masks(&light_engine.sky_light);
    let block = block_light_masks(&light_engine.block_light);
    Ok(LightData {
        trust_edges: true,
        sky_light_mask: BitSet::from_u64(sky.mask),
        block_light_mask: BitSet::from_u64(block.mask),
        empty_sky_light_mask: BitSet::from_u64(sky.empty_mask),
        empty_block_light_mask: BitSet::from_u64(block.empty_mask),
        sky_light_arrays: sky.arrays,
        block_light_arrays: block.arrays,
    })
}

/// One light layer as the packet carries it. Bit 0 is the section below the world, bit `n + 1`
/// the one above it.
#[derive(Default)]
struct LayerMasks {
    mask: u64,
    empty_mask: u64,
    arrays: Vec<Vec<u8>>,
}

impl LayerMasks {
    fn data(&mut self, bit: usize, data: Vec<u8>) {
        self.mask |= 1 << bit;
        self.arrays.push(data);
    }

    const fn empty(&mut self, bit: usize) {
        self.empty_mask |= 1 << bit;
    }

    /// The client turns an empty-mask bit into `new DataLayer()`, which reads 0 everywhere, so
    /// only an all-dark section may go there (vanilla `DataLayer::isEmpty`). A uniform nonzero
    /// section needs a real array.
    fn section(&mut self, bit: usize, container: &LightContainer) {
        match container {
            LightContainer::Full(data) => self.data(bit, data.to_vec()),
            LightContainer::Empty(0) => self.empty(bit),
            LightContainer::Empty(level) => self.data(bit, filled_array(*level)),
        }
    }
}

fn filled_array(level: u8) -> Vec<u8> {
    vec![level << 4 | level; LightContainer::ARRAY_SIZE]
}

/// Sky light the way vanilla 26.4 sends it. The client's `SkyLightSectionStorage::getLightValue`
/// answers 15 for every section above the highest one it holds a layer for, so open sky above the
/// terrain is left out entirely. Only the first open section is sent, as a full array of 15s:
/// vanilla keeps a layer for the neighbour of the top non-empty section, created as
/// `new DataLayer(15)`.
fn sky_light_masks(sky: &[LightContainer]) -> LayerMasks {
    let mut out = LayerMasks::default();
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
    // The first open section; the one above the world when the terrain reaches the build limit.
    out.data(top + 2, filled_array(15));
    out
}

/// Block light: the client reads absent and empty sections alike as 0.
fn block_light_masks(block: &[LightContainer]) -> LayerMasks {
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
        let masks = sky_light_masks(&sky);

        // Bit 0 and the four dark sections are empty; nothing above the surface is.
        assert_eq!(masks.empty_mask, 0b1_1111);
        // The surface section and the first open one carry arrays; the rest is left to the client.
        assert_eq!(masks.mask, 1 << 5 | 1 << 6);
        assert_eq!(masks.arrays.len(), 2);
        assert!(masks.arrays[1].iter().all(|&b| b == 0xFF));
        assert_eq!(masks.mask & masks.empty_mask, 0);
    }

    #[test]
    fn uniform_lit_section_below_terrain_gets_an_array() {
        let sky = column(|i| match i {
            2 => LightContainer::new_filled(3),
            _ => LightContainer::Empty(15),
        });
        let masks = sky_light_masks(&sky);
        assert_eq!(masks.empty_mask, 1);
        assert_eq!(masks.mask, 0b1_1110);
        assert!(masks.arrays[0].iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn terrain_at_build_limit_sends_open_section_above_world() {
        let sky = column(|_| LightContainer::new_filled(15));
        let masks = sky_light_masks(&sky);
        assert_eq!(masks.mask, ((1 << 25) - 1) << 1);
        assert_eq!(masks.arrays.len(), 25);
    }

    #[test]
    fn fully_open_column_sends_no_sky() {
        let masks = sky_light_masks(&column(|_| LightContainer::Empty(15)));
        assert_eq!((masks.mask, masks.empty_mask), (0, 0));
        assert!(masks.arrays.is_empty());
    }

    #[test]
    fn uniform_block_light_is_not_zeroed() {
        let block = column(|i| match i {
            1 => LightContainer::Empty(9),
            _ => LightContainer::Empty(0),
        });
        let masks = block_light_masks(&block);
        assert_eq!(masks.mask, 1 << 2);
        assert_eq!(masks.empty_mask, ((1u64 << 26) - 1) & !(1 << 2));
        assert!(masks.arrays[0].iter().all(|&b| b == 0x99));
    }
}
