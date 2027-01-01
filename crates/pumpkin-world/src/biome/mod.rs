use rustc_hash::FxHashSet;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::sync::LazyLock;

use pumpkin_data::chunk::{Biome, BiomeTree, NETHER_BIOME_SOURCE, OVERWORLD_BIOME_SOURCE};

use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;
pub mod cached_chunk_resolver;
pub mod custom;
pub mod end;
pub mod multi_noise;
pub mod position_finder;

pub use position_finder::{
    Climate, ClimateSampler, DistanceMetric, FittestPositionFinder, FittestPositionFinderResult,
    ParameterList, RTree, RTreeLeaf, RTreeNode, RTreeSubTree, SpawnFinder, SpawnFinderResult,
};
pub use pumpkin_data::chunk::{
    Parameter, ParameterPoint, ParameterRange, TargetPoint, quantize_coord, unquantize_coord,
};

#[repr(C, align(64))]
#[derive(Clone, Copy, Default)]
struct FlatNode {
    min: [i32; 7],
    max_m1: [i32; 7],
    child_or_leaf: i32,
    len: u32,
}

const _: () = assert!(std::mem::size_of::<FlatNode>() == 64);
const _: () = assert!(std::mem::offset_of!(FlatNode, max_m1) == 28);

impl FlatNode {
    #[inline]
    fn squared_distance(&self, p: &[i32; 7]) -> i64 {
        let d0 = (p[0] - self.max_m1[0]).max(self.min[0] - p[0]).max(0) as i64;
        let d1 = (p[1] - self.max_m1[1]).max(self.min[1] - p[1]).max(0) as i64;
        let d2 = (p[2] - self.max_m1[2]).max(self.min[2] - p[2]).max(0) as i64;
        let d3 = (p[3] - self.max_m1[3]).max(self.min[3] - p[3]).max(0) as i64;
        let d4 = (p[4] - self.max_m1[4]).max(self.min[4] - p[4]).max(0) as i64;
        let d5 = (p[5] - self.max_m1[5]).max(self.min[5] - p[5]).max(0) as i64;
        let d6 = (p[6] - self.max_m1[6]).max(self.min[6] - p[6]).max(0) as i64;
        d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3 + d4 * d4 + d5 * d5 + d6 * d6
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    #[inline]
    fn squared_distance_avx2(&self, pv: std::arch::x86_64::__m256i) -> i64 {
        use std::arch::x86_64::{
            _mm_add_epi64, _mm_cvtsi128_si64, _mm_srli_si128, _mm256_add_epi64, _mm256_and_si256,
            _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_max_epi32,
            _mm256_mul_epi32, _mm256_setr_epi32, _mm256_setzero_si256, _mm256_srli_epi64,
            _mm256_sub_epi32,
        };
        // SAFETY: `FlatNode` is 64 bytes (`repr(C, align(64))`): `min` starts at byte 0
        // (reads 0..32) and `max_m1` starts at byte 28 (reads 28..60), both strictly within
        // the struct. `_mm256_loadu_si256` performs an unaligned load.
        let (min_v, max_v) = unsafe {
            let min_ptr = std::ptr::from_ref(self).cast();
            let max_ptr = std::ptr::from_ref(self).cast::<u8>().add(28).cast();
            (_mm256_loadu_si256(min_ptr), _mm256_loadu_si256(max_ptr))
        };
        let zero = _mm256_setzero_si256();
        let above = _mm256_sub_epi32(pv, max_v);
        let below = _mm256_sub_epi32(min_v, pv);
        let d = _mm256_max_epi32(_mm256_max_epi32(above, below), zero);
        // Mask off lane 7 (which overlaps `max_m1[0]` / `child_or_leaf`).
        let mask7 = _mm256_setr_epi32(-1, -1, -1, -1, -1, -1, -1, 0);
        let d = _mm256_and_si256(d, mask7);
        let sq_even = _mm256_mul_epi32(d, d);
        let d_odd = _mm256_srli_epi64::<32>(d);
        let sq_odd = _mm256_mul_epi32(d_odd, d_odd);
        let sum4 = _mm256_add_epi64(sq_even, sq_odd);
        let lo = _mm256_castsi256_si128(sum4);
        let hi = _mm256_extracti128_si256::<1>(sum4);
        let sum2 = _mm_add_epi64(lo, hi);
        let sum1 = _mm_add_epi64(sum2, _mm_srli_si128::<8>(sum2));
        _mm_cvtsi128_si64(sum1)
    }
}

struct FlatBiomeTree {
    nodes: Box<[FlatNode]>,
    leaves: Box<[&'static Biome]>,
    root_len: usize,
}

#[derive(Clone, Copy)]
struct CachedFlatLeaf {
    kind: FlatTreeKind,
    node_idx: usize,
    point: [i32; 7],
    biome: &'static Biome,
}

impl FlatBiomeTree {
    fn from_tree(root: &'static BiomeTree) -> Self {
        fn build_children(
            children: &'static [BiomeTree],
            nodes: &mut Vec<FlatNode>,
            leaves: &mut Vec<&'static Biome>,
        ) -> usize {
            let start = nodes.len();
            nodes.resize(start + children.len(), FlatNode::default());
            for (i, child) in children.iter().enumerate() {
                let params = match child {
                    BiomeTree::Leaf { parameters, .. } | BiomeTree::Branch { parameters, .. } => {
                        parameters
                    }
                };
                let min = std::array::from_fn(|d| params[d].min as i32);
                let max_m1 = std::array::from_fn(|d| (params[d].max as i32).saturating_sub(1));
                match child {
                    BiomeTree::Leaf { biome, .. } => {
                        let leaf_idx = leaves.len();
                        leaves.push(biome);
                        nodes[start + i] = FlatNode {
                            min,
                            max_m1,
                            child_or_leaf: !(leaf_idx as i32),
                            len: 0,
                        };
                    }
                    BiomeTree::Branch {
                        nodes: grand_children,
                        ..
                    } => {
                        let child_start = build_children(grand_children, nodes, leaves);
                        nodes[start + i] = FlatNode {
                            min,
                            max_m1,
                            child_or_leaf: child_start as i32,
                            len: grand_children.len() as u32,
                        };
                    }
                }
            }
            start
        }

        let BiomeTree::Branch {
            nodes: root_children,
            ..
        } = root
        else {
            unreachable!()
        };
        let mut nodes = Vec::with_capacity(8192);
        let mut leaves = Vec::with_capacity(8192);
        build_children(root_children, &mut nodes, &mut leaves);
        Self {
            nodes: nodes.into_boxed_slice(),
            leaves: leaves.into_boxed_slice(),
            root_len: root_children.len(),
        }
    }

    #[inline]
    fn clamp_point(p64: &[i64; 7]) -> [i32; 7] {
        [
            p64[0].clamp(-1_000_000_000, 1_000_000_000) as i32,
            p64[1].clamp(-1_000_000_000, 1_000_000_000) as i32,
            p64[2].clamp(-1_000_000_000, 1_000_000_000) as i32,
            p64[3].clamp(-1_000_000_000, 1_000_000_000) as i32,
            p64[4].clamp(-1_000_000_000, 1_000_000_000) as i32,
            p64[5].clamp(-1_000_000_000, 1_000_000_000) as i32,
            p64[6].clamp(-1_000_000_000, 1_000_000_000) as i32,
        ]
    }

    #[inline]
    fn get(
        &self,
        kind: FlatTreeKind,
        p64: &[i64; 7],
        cache: &mut Option<CachedFlatLeaf>,
    ) -> &'static Biome {
        let p = Self::clamp_point(p64);
        if let Some(prev) = cache
            && prev.kind == kind
            && p == prev.point
        {
            return prev.biome;
        }
        let (mut best_dist, mut best_idx) = if let Some(prev) = *cache
            && prev.kind == kind
        {
            let node = &self.nodes[prev.node_idx];
            let dist = node.squared_distance(&p);
            if dist == 0 {
                if let Some(c) = cache {
                    c.point = p;
                }
                return prev.biome;
            }
            (dist, prev.node_idx)
        } else {
            (i64::MAX, 0)
        };
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("avx2") {
                // SAFETY: AVX2 availability was just verified by `is_x86_feature_detected!`.
                unsafe {
                    self.search_avx2_entry(&p, &mut best_dist, &mut best_idx);
                }
            } else {
                self.search(0, self.root_len, &p, &mut best_dist, &mut best_idx);
            }
        }
        #[cfg(not(target_arch = "x86_64"))]
        self.search(0, self.root_len, &p, &mut best_dist, &mut best_idx);
        let leaf_idx = (!self.nodes[best_idx].child_or_leaf) as usize;
        let biome = self.leaves[leaf_idx];
        *cache = Some(CachedFlatLeaf {
            kind,
            node_idx: best_idx,
            point: p,
            biome,
        });
        biome
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn populate_chunk_biomes_avx2(
        &self,
        kind: FlatTreeKind,
        buffers: &crate::generation::noise::router::multi_noise_sampler::FilledChunkBiomeBuffers<
            '_,
        >,
        flat_biome_map: &mut [u8],
        biome_height: usize,
        sections: usize,
        cache: &mut Option<CachedFlatLeaf>,
    ) -> usize {
        for sec in 0..sections {
            let sec_y = sec << 2;
            let y_end = (sec_y + 4).min(biome_height);
            for x in 0..4usize {
                let x_biome_base = biome_height * 4 * x;
                for y in sec_y..y_end {
                    let xy_biome_base = x_biome_base + y * 4;
                    for z in 0..4usize {
                        let p = Self::clamp_point(&buffers.point(x, y, z));
                        if let Some(prev) = cache
                            && prev.kind == kind
                            && p == prev.point
                        {
                            flat_biome_map[xy_biome_base + z] = prev.biome.id;
                            continue;
                        }
                        let pv = std::arch::x86_64::_mm256_setr_epi32(
                            p[0], p[1], p[2], p[3], p[4], p[5], p[6], 0,
                        );
                        let (mut best_dist, mut best_idx) = if let Some(prev) = *cache
                            && prev.kind == kind
                        {
                            let dist = self.nodes[prev.node_idx].squared_distance_avx2(pv);
                            if dist == 0 {
                                if let Some(c) = cache {
                                    c.point = p;
                                }
                                flat_biome_map[xy_biome_base + z] = prev.biome.id;
                                continue;
                            }
                            (dist, prev.node_idx)
                        } else {
                            (i64::MAX, 0)
                        };
                        self.search_avx2(0, self.root_len, pv, &mut best_dist, &mut best_idx);
                        let leaf_idx = (!self.nodes[best_idx].child_or_leaf) as usize;
                        let biome = self.leaves[leaf_idx];
                        *cache = Some(CachedFlatLeaf {
                            kind,
                            node_idx: best_idx,
                            point: p,
                            biome,
                        });
                        flat_biome_map[xy_biome_base + z] = biome.id;
                    }
                }
            }
        }
        sections
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn search_avx2_entry(&self, p: &[i32; 7], best_dist: &mut i64, best_node: &mut usize) {
        let pv = std::arch::x86_64::_mm256_setr_epi32(p[0], p[1], p[2], p[3], p[4], p[5], p[6], 0);
        self.search_avx2(0, self.root_len, pv, best_dist, best_node);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn search_avx2(
        &self,
        start: usize,
        len: usize,
        pv: std::arch::x86_64::__m256i,
        best_dist: &mut i64,
        best_node: &mut usize,
    ) {
        let children = &self.nodes[start..start + len];
        for (i, node) in children.iter().enumerate() {
            let dist = node.squared_distance_avx2(pv);
            if dist >= *best_dist {
                continue;
            }
            if node.child_or_leaf < 0 {
                *best_dist = dist;
                *best_node = start + i;
                if dist == 0 {
                    return;
                }
            } else {
                self.search_avx2(
                    node.child_or_leaf as usize,
                    node.len as usize,
                    pv,
                    best_dist,
                    best_node,
                );
                if *best_dist == 0 {
                    return;
                }
            }
        }
    }

    #[inline]
    fn search(
        &self,
        start: usize,
        len: usize,
        p: &[i32; 7],
        best_dist: &mut i64,
        best_node: &mut usize,
    ) {
        let children = &self.nodes[start..start + len];
        for (i, node) in children.iter().enumerate() {
            let dist = node.squared_distance(p);
            if dist >= *best_dist {
                continue;
            }
            if node.child_or_leaf < 0 {
                *best_dist = dist;
                *best_node = start + i;
                if dist == 0 {
                    return;
                }
            } else {
                self.search(
                    node.child_or_leaf as usize,
                    node.len as usize,
                    p,
                    best_dist,
                    best_node,
                );
                if *best_dist == 0 {
                    return;
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlatTreeKind {
    Overworld,
    Nether,
}

static OVERWORLD_FLAT_TREE: LazyLock<FlatBiomeTree> =
    LazyLock::new(|| FlatBiomeTree::from_tree(&OVERWORLD_BIOME_SOURCE));
static NETHER_FLAT_TREE: LazyLock<FlatBiomeTree> =
    LazyLock::new(|| FlatBiomeTree::from_tree(&NETHER_BIOME_SOURCE));

thread_local! {
    /// A shortcut; check if last used biome is what we should use.
    ///
    /// Keyed by the tree the leaf came from. `BiomeTree::get` seeds its search distance from
    /// this leaf and only accepts strictly closer nodes, so a leaf cached from one dimension's
    /// tree would otherwise beat every node of another's and be returned unchanged. Vanilla
    /// stores `lastResult` on the `RTree` itself rather than sharing one across all of them.
    static LAST_FLAT_LEAF: RefCell<Option<CachedFlatLeaf>> =
        const { RefCell::new(None) };
}

pub fn reset_last_biome_leaf() {
    LAST_FLAT_LEAF.with_borrow_mut(|last_result| *last_result = None);
}

pub trait BiomeSupplier {
    fn biome(&self, x: i32, y: i32, z: i32, noise: &mut MultiNoiseSampler<'_>) -> &'static Biome;
}

#[derive(Clone, Copy)]
pub struct MultiNoiseBiomeSupplier {
    source: &'static BiomeTree,
    flat_kind: FlatTreeKind,
}

impl MultiNoiseBiomeSupplier {
    pub const OVERWORLD: Self = Self::new(&OVERWORLD_BIOME_SOURCE, FlatTreeKind::Overworld);
    pub const NETHER: Self = Self::new(&NETHER_BIOME_SOURCE, FlatTreeKind::Nether);

    #[must_use]
    pub fn from_preset(preset: &str) -> Option<Self> {
        let preset = preset.strip_prefix("minecraft:").unwrap_or(preset);
        match preset {
            "overworld" | "large_biomes" | "amplified" => Some(Self::OVERWORLD),
            "nether" => Some(Self::NETHER),
            _ => None,
        }
    }

    const fn new(source: &'static BiomeTree, flat_kind: FlatTreeKind) -> Self {
        Self { source, flat_kind }
    }

    /// Populates a chunk's `flat_biome_map` from a pre-filled 4x`biome_height`x4
    /// `MultiNoiseSampler` volume in vanilla's section -> x -> y -> z traversal order
    /// (preserving `last_result` tie-breaking on shared R-tree box faces) without
    /// coordinate-to-index division or per-cell TLS borrows.
    pub(crate) fn populate_chunk_biomes(
        &self,
        multi_noise_sampler: &MultiNoiseSampler<'_>,
        flat_biome_map: &mut [u8],
        biome_height: usize,
    ) {
        let Some(buffers) = multi_noise_sampler.filled_chunk_buffers(biome_height) else {
            debug_assert!(
                false,
                "populate_chunk_biomes requires a pre-filled 4x{biome_height}x4 volume"
            );
            return;
        };
        let flat_biome_map = &mut flat_biome_map[..16 * biome_height];
        let flat_tree = match self.flat_kind {
            FlatTreeKind::Overworld => &*OVERWORLD_FLAT_TREE,
            FlatTreeKind::Nether => &*NETHER_FLAT_TREE,
        };
        let sections = biome_height.div_ceil(4);
        LAST_FLAT_LEAF.with_borrow_mut(|last_result| {
            #[cfg(target_arch = "x86_64")]
            if is_x86_feature_detected!("avx2") {
                // SAFETY: AVX2 availability verified by `is_x86_feature_detected!`.
                let _ = unsafe {
                    flat_tree.populate_chunk_biomes_avx2(
                        self.flat_kind,
                        &buffers,
                        flat_biome_map,
                        biome_height,
                        sections,
                        last_result,
                    )
                };
                return;
            }
            for sec in 0..sections {
                let sec_y = sec << 2;
                let y_end = (sec_y + 4).min(biome_height);
                for x in 0..4usize {
                    let x_biome_base = biome_height * 4 * x;
                    for y in sec_y..y_end {
                        let xy_biome_base = x_biome_base + y * 4;
                        for z in 0..4usize {
                            let point_list = buffers.point(x, y, z);
                            let biome = flat_tree.get(self.flat_kind, &point_list, last_result);
                            flat_biome_map[xy_biome_base + z] = biome.id;
                        }
                    }
                }
            }
        });
    }
}

impl BiomeSupplier for MultiNoiseBiomeSupplier {
    fn biome(&self, x: i32, y: i32, z: i32, noise: &mut MultiNoiseSampler<'_>) -> &'static Biome {
        let point = noise.sample(x, y, z);
        let point_list = point.convert_to_list();
        let flat_tree = match self.flat_kind {
            FlatTreeKind::Overworld => &*OVERWORLD_FLAT_TREE,
            FlatTreeKind::Nether => &*NETHER_FLAT_TREE,
        };
        LAST_FLAT_LEAF
            .with_borrow_mut(|last_result| flat_tree.get(self.flat_kind, &point_list, last_result))
    }
}

#[derive(Clone, Copy)]
pub struct FixedBiomeSupplier {
    pub biome: &'static Biome,
}

impl FixedBiomeSupplier {
    #[must_use]
    pub const fn new(biome: &'static Biome) -> Self {
        Self { biome }
    }
}

impl BiomeSupplier for FixedBiomeSupplier {
    fn biome(
        &self,
        _x: i32,
        _y: i32,
        _z: i32,
        _noise: &mut MultiNoiseSampler<'_>,
    ) -> &'static Biome {
        self.biome
    }
}

#[derive(Clone, Copy)]
pub enum ActiveBiomeSupplier {
    MultiNoise(MultiNoiseBiomeSupplier),
    End(end::TheEndBiomeSupplier),
    Fixed(FixedBiomeSupplier),
}

impl BiomeSupplier for ActiveBiomeSupplier {
    fn biome(&self, x: i32, y: i32, z: i32, noise: &mut MultiNoiseSampler<'_>) -> &'static Biome {
        match self {
            Self::MultiNoise(supplier) => supplier.biome(x, y, z, noise),
            Self::End(supplier) => supplier.biome(x, y, z, noise),
            Self::Fixed(supplier) => supplier.biome(x, y, z, noise),
        }
    }
}

impl ActiveBiomeSupplier {
    #[must_use]
    pub fn possible_biomes(&self) -> FxHashSet<u16> {
        fn collect(tree: &BiomeTree, biomes: &mut FxHashSet<u16>) {
            match tree {
                BiomeTree::Leaf { biome, .. } => {
                    biomes.insert(u16::from(biome.id));
                }
                BiomeTree::Branch { nodes, .. } => {
                    for node in *nodes {
                        collect(node, biomes);
                    }
                }
            }
        }

        match self {
            Self::MultiNoise(supplier) => {
                let mut biomes = FxHashSet::default();
                collect(supplier.source, &mut biomes);
                biomes
            }
            Self::End(_) => end::TheEndBiomeSupplier::POSSIBLE_BIOMES
                .iter()
                .map(|biome| u16::from(biome.id))
                .collect(),
            Self::Fixed(supplier) => std::iter::once(u16::from(supplier.biome.id)).collect(),
        }
    }

    #[must_use]
    pub fn from_biome_source(
        source: Option<&crate::world_info::BiomeSource>,
        dimension: &pumpkin_data::dimension::Dimension,
    ) -> Self {
        match source {
            Some(crate::world_info::BiomeSource::Fixed { biome, .. }) => {
                let clean = biome.strip_prefix("minecraft:").unwrap_or(biome);
                let resolved = pumpkin_data::biome::Biome::from_name(clean)
                    .unwrap_or(&pumpkin_data::biome::Biome::PLAINS);
                Self::Fixed(FixedBiomeSupplier::new(resolved))
            }
            Some(crate::world_info::BiomeSource::WithPreset { preset, .. }) => {
                let clean = preset.strip_prefix("minecraft:").unwrap_or(preset);
                if clean == "nether" {
                    Self::MultiNoise(MultiNoiseBiomeSupplier::NETHER)
                } else {
                    Self::MultiNoise(MultiNoiseBiomeSupplier::OVERWORLD)
                }
            }
            Some(crate::world_info::BiomeSource::Simple { biome_type }) => {
                let clean = biome_type.strip_prefix("minecraft:").unwrap_or(biome_type);
                if clean == "the_end" {
                    Self::End(end::TheEndBiomeSupplier)
                } else if clean == "the_nether" {
                    Self::MultiNoise(MultiNoiseBiomeSupplier::NETHER)
                } else {
                    Self::from_dimension(dimension)
                }
            }
            None => Self::from_dimension(dimension),
        }
    }

    #[must_use]
    pub fn from_dimension(dimension: &pumpkin_data::dimension::Dimension) -> Self {
        if dimension == &pumpkin_data::dimension::Dimension::THE_END {
            Self::End(end::TheEndBiomeSupplier)
        } else if dimension == &pumpkin_data::dimension::Dimension::THE_NETHER {
            Self::MultiNoise(MultiNoiseBiomeSupplier::NETHER)
        } else {
            Self::MultiNoise(MultiNoiseBiomeSupplier::OVERWORLD)
        }
    }
}

#[must_use]
pub fn hash_seed(seed: u64) -> i64 {
    let mut hasher = Sha256::new();
    hasher.update(seed.to_le_bytes());
    let result = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&result[..8]);
    i64::from_le_bytes(bytes)
}

#[cfg(test)]
mod test {
    use pumpkin_data::{chunk::Biome, dimension::Dimension};
    use serde::Deserialize;

    use crate::{
        ProtoChunk, chunk::palette::VANILLA_BIOME_BITS,
        generation::noise::router::multi_noise_sampler::MultiNoiseSampler,
    };

    use super::{BiomeSupplier, MultiNoiseBiomeSupplier, hash_seed};

    #[test]
    fn biome_desert() {
        use crate::generation::generator::{GeneratorInit, VanillaGenerator};
        use pumpkin_util::world_seed::Seed;
        let seed = 13579;
        let generator = VanillaGenerator::new(Seed(seed as u64), Dimension::OVERWORLD);
        let mut sampler = MultiNoiseSampler::generate(&generator.base_router.multi_noise);
        let biome = MultiNoiseBiomeSupplier::OVERWORLD.biome(-24, 1, 8, &mut sampler);
        assert_eq!(biome, &Biome::DESERT);
    }

    #[test]
    fn wide_area_surface() {
        use crate::generation::generator::{GeneratorInit, VanillaGenerator, WorldGenerator};
        use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;
        use pumpkin_util::world_seed::Seed;
        #[derive(Deserialize)]
        struct BiomeData {
            x: i32,
            z: i32,
            data: Vec<(i32, i32, i32, u8)>,
        }

        let expected_data: Vec<BiomeData> =
            include_json!("../../../../assets/tests/biome_no_blend_no_beard_0.json");

        let seed = 0;
        let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
            Seed(seed as u64),
            Dimension::OVERWORLD,
        )));
        let WorldGenerator::Noise(generator) = &world_gen else {
            unreachable!()
        };

        for data in expected_data {
            let chunk_x = data.x;
            let chunk_z = data.z;

            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);

            let mut multi_noise_sampler =
                MultiNoiseSampler::generate(&generator.base_router.multi_noise);

            chunk.populate_biomes(generator, &mut multi_noise_sampler);

            for (biome_x, biome_y, biome_z, biome_id) in data.data {
                let calculated_biome = chunk.get_biome(biome_x, biome_y, biome_z);

                assert_eq!(
                    biome_id,
                    calculated_biome.id,
                    "Expected {:?} was {:?} at {},{},{} ({},{})",
                    Biome::from_id(biome_id),
                    calculated_biome,
                    biome_x,
                    biome_y,
                    biome_z,
                    data.x,
                    data.z
                );
            }
        }
    }

    #[test]
    fn hash_seed_test() {
        let hashed_seed = hash_seed(0);
        assert_eq!(8794265229978523055, hashed_seed);

        let hashed_seed = hash_seed((-777i64) as u64);
        assert_eq!(-1087248400229165450, hashed_seed);
    }

    #[test]
    fn proper_network_bits_per_entry() {
        let id_to_test = 1 << VANILLA_BIOME_BITS;
        assert!(
            Biome::from_id(id_to_test).is_none(),
            "We need to update our constants!"
        );
    }

    /// A leaf cached from one dimension's biome tree must never seed another dimension's
    /// search, or the Nether fills with overworld biomes (and their mobs and features).
    #[test]
    fn nether_chunks_only_contain_nether_biomes() {
        use crate::generation::generator::{GeneratorInit, VanillaGenerator, WorldGenerator};
        use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;
        use pumpkin_util::world_seed::Seed;

        let fill = |dimension: Dimension, chunk_x: i32, chunk_z: i32| -> Vec<u8> {
            let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
                Seed(0),
                dimension,
            )));
            let WorldGenerator::Noise(generator) = &world_gen else {
                unreachable!()
            };
            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
            let mut sampler = MultiNoiseSampler::generate(&generator.base_router.multi_noise);
            chunk.populate_biomes(generator, &mut sampler);
            let mut biomes = Vec::new();
            for y in 0..8 {
                for x in 0..4 {
                    for z in 0..4 {
                        biomes.push(chunk.get_biome(x, y, z).id);
                    }
                }
            }
            biomes
        };

        // Warm the thread-local leaf cache with overworld leaves, then generate a Nether
        // chunk on the same thread.
        let _ = fill(Dimension::OVERWORLD, 0, 0);
        let nether = fill(Dimension::THE_NETHER, 0, 0);

        let nether_ids: Vec<u8> = [
            "nether_wastes",
            "soul_sand_valley",
            "crimson_forest",
            "warped_forest",
            "basalt_deltas",
        ]
        .iter()
        .map(|name| Biome::from_name(name).unwrap().id)
        .collect();

        let leaked: Vec<&str> = nether
            .iter()
            .filter(|id| !nether_ids.contains(id))
            .filter_map(|id| Biome::from_id(*id).map(|biome| biome.registry_id))
            .collect();
        assert!(
            leaked.is_empty(),
            "non-Nether biomes generated in a Nether chunk: {leaked:?}"
        );
    }
}
