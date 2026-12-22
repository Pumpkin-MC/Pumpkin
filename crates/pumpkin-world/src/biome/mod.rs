use rustc_hash::FxHashSet;
use sha2::{Digest, Sha256};
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::__m256i;
use std::cell::RefCell;

use pumpkin_data::chunk::{
    Biome, FlatBiomeNode, NETHER_FLAT_BIOME_TREE, OVERWORLD_FLAT_BIOME_TREE, StaticFlatBiomeTree,
};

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

#[inline]
fn flat_node_squared_distance(node: &FlatBiomeNode, p: &[i32; 7]) -> i64 {
    let d0 = (p[0] - i32::from(node.max[0]) + 1)
        .max(i32::from(node.min[0]) - p[0])
        .max(0) as i64;
    let d1 = (p[1] - i32::from(node.max[1]) + 1)
        .max(i32::from(node.min[1]) - p[1])
        .max(0) as i64;
    let d2 = (p[2] - i32::from(node.max[2]) + 1)
        .max(i32::from(node.min[2]) - p[2])
        .max(0) as i64;
    let d3 = (p[3] - i32::from(node.max[3]) + 1)
        .max(i32::from(node.min[3]) - p[3])
        .max(0) as i64;
    let d4 = (p[4] - i32::from(node.max[4]) + 1)
        .max(i32::from(node.min[4]) - p[4])
        .max(0) as i64;
    let d5 = (p[5] - i32::from(node.max[5]) + 1)
        .max(i32::from(node.min[5]) - p[5])
        .max(0) as i64;
    let d6 = (p[6] - i32::from(node.max[6]) + 1)
        .max(i32::from(node.min[6]) - p[6])
        .max(0) as i64;
    d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3 + d4 * d4 + d5 * d5 + d6 * d6
}

#[cfg(target_arch = "x86_64")]
const _: () = {
    assert!(std::mem::size_of::<FlatBiomeNode>() == 32);
    assert!(std::mem::offset_of!(FlatBiomeNode, max) + 16 <= std::mem::size_of::<FlatBiomeNode>());
};

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn flat_node_squared_distance_avx2(
    node: &FlatBiomeNode,
    pv: __m256i,
    pv_plus_1: __m256i,
    zero: __m256i,
    mask7: __m256i,
) -> i64 {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi64, _mm_cvtsi128_si64, _mm_loadu_si128, _mm_unpackhi_epi64,
        _mm256_add_epi64, _mm256_and_si256, _mm256_castsi256_si128, _mm256_cvtepi16_epi32,
        _mm256_extracti128_si256, _mm256_max_epi32, _mm256_mul_epi32, _mm256_srli_epi64,
        _mm256_sub_epi32,
    };
    let base = std::ptr::from_ref(node).cast::<u8>();
    // SAFETY: `base` has provenance over the entire 32-byte `FlatBiomeNode` (compile-time asserted above).
    // Bytes 0..16 cover `min[0..7]` plus 2 trailing bytes masked off by `mask7`; bytes `offset_of!(max)..+16`
    // cover `max[0..7]` plus 2 trailing bytes masked off by `mask7`.
    #[expect(clippy::cast_ptr_alignment)]
    let (min128, max128) = unsafe {
        (
            _mm_loadu_si128(base.cast::<__m128i>()),
            _mm_loadu_si128(
                base.add(std::mem::offset_of!(FlatBiomeNode, max))
                    .cast::<__m128i>(),
            ),
        )
    };
    let minv = _mm256_cvtepi16_epi32(min128);
    let maxv = _mm256_cvtepi16_epi32(max128);
    let d = _mm256_max_epi32(
        _mm256_max_epi32(
            _mm256_sub_epi32(pv_plus_1, maxv),
            _mm256_sub_epi32(minv, pv),
        ),
        zero,
    );
    let d = _mm256_and_si256(d, mask7);
    let even_sq = _mm256_mul_epi32(d, d);
    let odd = _mm256_srli_epi64(d, 32);
    let odd_sq = _mm256_mul_epi32(odd, odd);
    let sum4 = _mm256_add_epi64(even_sq, odd_sq);
    let hi = _mm256_extracti128_si256(sum4, 1);
    let lo = _mm256_castsi256_si128(sum4);
    let sum2 = _mm_add_epi64(lo, hi);
    let sum1 = _mm_add_epi64(sum2, _mm_unpackhi_epi64(sum2, sum2));
    _mm_cvtsi128_si64(sum1)
}

#[derive(Clone, Copy)]
struct CachedFlatLeaf {
    kind: FlatTreeKind,
    node_idx: usize,
    point: [i32; 7],
    biome: &'static Biome,
}

#[inline]
fn flat_tree_get(
    tree: &StaticFlatBiomeTree,
    kind: FlatTreeKind,
    p64: &[i64; 7],
    cache: &mut Option<CachedFlatLeaf>,
) -> &'static Biome {
    let p: [i32; 7] = [
        p64[0].clamp(-1_000_000_000, 1_000_000_000) as i32,
        p64[1].clamp(-1_000_000_000, 1_000_000_000) as i32,
        p64[2].clamp(-1_000_000_000, 1_000_000_000) as i32,
        p64[3].clamp(-1_000_000_000, 1_000_000_000) as i32,
        p64[4].clamp(-1_000_000_000, 1_000_000_000) as i32,
        p64[5].clamp(-1_000_000_000, 1_000_000_000) as i32,
        p64[6].clamp(-1_000_000_000, 1_000_000_000) as i32,
    ];
    if let Some(prev) = cache
        && prev.kind == kind
        && p == prev.point
    {
        return prev.biome;
    }
    let lb = flat_node_squared_distance(&tree.root_bounds, &p);
    let (mut best_dist, mut best_idx) = if let Some(prev) = *cache
        && prev.kind == kind
    {
        let node = &tree.nodes[prev.node_idx];
        let dist = flat_node_squared_distance(node, &p);
        if dist == lb {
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
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: is_x86_feature_detected!("avx2") verified AVX2 support.
        unsafe { flat_tree_search_avx2_entry(tree, &p, lb, &mut best_dist, &mut best_idx) };
    } else {
        flat_tree_search(
            tree.nodes,
            0,
            tree.root_len,
            &p,
            lb,
            &mut best_dist,
            &mut best_idx,
        );
    }
    #[cfg(not(target_arch = "x86_64"))]
    flat_tree_search(
        tree.nodes,
        0,
        tree.root_len,
        &p,
        lb,
        &mut best_dist,
        &mut best_idx,
    );
    let biome_id = (!tree.nodes[best_idx].child_or_leaf) as u8;
    let biome = Biome::from_id(biome_id).unwrap_or(&Biome::THE_VOID);
    *cache = Some(CachedFlatLeaf {
        kind,
        node_idx: best_idx,
        point: p,
        biome,
    });
    biome
}

#[inline]
fn flat_tree_search(
    nodes: &[FlatBiomeNode],
    start: usize,
    len: usize,
    p: &[i32; 7],
    lb: i64,
    best_dist: &mut i64,
    best_node: &mut usize,
) {
    let children = &nodes[start..start + len];
    for (i, node) in children.iter().enumerate() {
        let dist = flat_node_squared_distance(node, p);
        if dist >= *best_dist {
            continue;
        }
        if node.child_or_leaf < 0 {
            *best_dist = dist;
            *best_node = start + i;
            if dist == lb {
                return;
            }
        } else {
            flat_tree_search(
                nodes,
                node.child_or_leaf as usize,
                node.len as usize,
                p,
                lb,
                best_dist,
                best_node,
            );
            if *best_dist == lb {
                return;
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn flat_tree_search_avx2_entry(
    tree: &StaticFlatBiomeTree,
    p: &[i32; 7],
    lb: i64,
    best_dist: &mut i64,
    best_node: &mut usize,
) {
    use std::arch::x86_64::{
        __m256i, _mm256_add_epi32, _mm256_loadu_si256, _mm256_set1_epi32, _mm256_setr_epi32,
        _mm256_setzero_si256,
    };
    let p8 = [p[0], p[1], p[2], p[3], p[4], p[5], p[6], 0];
    // SAFETY: p8 is an 8-element i32 array (32 bytes), and _mm256_loadu_si256 allows unaligned loads.
    #[expect(clippy::cast_ptr_alignment)]
    let pv = unsafe { _mm256_loadu_si256(p8.as_ptr().cast::<__m256i>()) };
    let pv_plus_1 = _mm256_add_epi32(pv, _mm256_set1_epi32(1));
    let zero = _mm256_setzero_si256();
    let mask7 = _mm256_setr_epi32(-1, -1, -1, -1, -1, -1, -1, 0);
    // SAFETY: Caller guarantees AVX2 is enabled on this CPU.
    let _ = unsafe {
        flat_tree_search_avx2(
            tree.nodes,
            0,
            tree.root_len,
            pv,
            pv_plus_1,
            zero,
            mask7,
            lb,
            best_dist,
            best_node,
        )
    };
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments)]
unsafe fn flat_tree_search_avx2(
    nodes: &[FlatBiomeNode],
    start: usize,
    len: usize,
    pv: __m256i,
    pv_plus_1: __m256i,
    zero: __m256i,
    mask7: __m256i,
    lb: i64,
    best_dist: &mut i64,
    best_node: &mut usize,
) -> bool {
    let children = &nodes[start..start + len];
    for (i, node) in children.iter().enumerate() {
        // SAFETY: Caller guarantees AVX2 is enabled on this CPU.
        let dist = unsafe { flat_node_squared_distance_avx2(node, pv, pv_plus_1, zero, mask7) };
        if dist >= *best_dist {
            continue;
        }
        if node.child_or_leaf < 0 {
            *best_dist = dist;
            *best_node = start + i;
            if dist == lb {
                return true;
            }
        } else {
            // SAFETY: Caller guarantees AVX2 is enabled on this CPU.
            if unsafe {
                flat_tree_search_avx2(
                    nodes,
                    node.child_or_leaf as usize,
                    node.len as usize,
                    pv,
                    pv_plus_1,
                    zero,
                    mask7,
                    lb,
                    best_dist,
                    best_node,
                )
            } {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlatTreeKind {
    Overworld,
    Nether,
}

thread_local! {
    /// A shortcut; check if last used biome is what we should use.
    ///
    /// Keyed by the tree the leaf came from. `flat_tree_get` seeds its search distance from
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
    tree: StaticFlatBiomeTree,
    flat_kind: FlatTreeKind,
}

impl MultiNoiseBiomeSupplier {
    pub const OVERWORLD: Self = Self::new(OVERWORLD_FLAT_BIOME_TREE, FlatTreeKind::Overworld);
    pub const NETHER: Self = Self::new(NETHER_FLAT_BIOME_TREE, FlatTreeKind::Nether);

    #[must_use]
    pub fn from_preset(preset: &str) -> Option<Self> {
        let preset = preset.strip_prefix("minecraft:").unwrap_or(preset);
        match preset {
            "overworld" | "large_biomes" | "amplified" => Some(Self::OVERWORLD),
            "nether" => Some(Self::NETHER),
            _ => None,
        }
    }

    const fn new(tree: StaticFlatBiomeTree, flat_kind: FlatTreeKind) -> Self {
        Self { tree, flat_kind }
    }

    #[expect(clippy::too_many_arguments)]
    pub(crate) fn fill_chunk_biomes(
        &self,
        start_biome_x: i32,
        start_biome_z: i32,
        bottom_section: i32,
        top_section: i32,
        min_biome_y: i32,
        biomes_per_section: i32,
        noise: &mut MultiNoiseSampler<'_>,
        mut write_biome: impl FnMut(i32, i32, i32, u8),
    ) {
        LAST_FLAT_LEAF.with_borrow_mut(|last_result| {
            for sec in bottom_section..=top_section {
                let start_biome_y = sec * biomes_per_section;
                for x in 0..biomes_per_section {
                    for y in 0..biomes_per_section {
                        for z in 0..biomes_per_section {
                            let point = noise.sample(
                                start_biome_x + x,
                                start_biome_y + y,
                                start_biome_z + z,
                            );
                            let point_list = point.convert_to_list();
                            let biome =
                                flat_tree_get(&self.tree, self.flat_kind, &point_list, last_result);
                            write_biome(x, start_biome_y + y - min_biome_y, z, biome.id);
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
        LAST_FLAT_LEAF.with_borrow_mut(|last_result| {
            flat_tree_get(&self.tree, self.flat_kind, &point_list, last_result)
        })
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
        match self {
            Self::MultiNoise(supplier) => supplier
                .tree
                .nodes
                .iter()
                .filter(|node| node.child_or_leaf < 0)
                .map(|node| u16::from((!node.child_or_leaf) as u8))
                .collect(),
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

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx2_flat_biome_search_matches_scalar() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        for tree in [
            &super::OVERWORLD_FLAT_BIOME_TREE,
            &super::NETHER_FLAT_BIOME_TREE,
        ] {
            for i in -64i32..64 {
                let p = [
                    i * 213,
                    i * -179,
                    i * 157 - 4000,
                    i * -131 + 2500,
                    i * 97,
                    i * -241,
                    0,
                ];
                let lb = super::flat_node_squared_distance(&tree.root_bounds, &p);
                let (mut s_dist, mut s_idx) = (i64::MAX, 0usize);
                super::flat_tree_search(
                    tree.nodes,
                    0,
                    tree.root_len,
                    &p,
                    lb,
                    &mut s_dist,
                    &mut s_idx,
                );
                let (mut v_dist, mut v_idx) = (i64::MAX, 0usize);
                // SAFETY: AVX2 checked above.
                #[expect(clippy::semicolon_if_nothing_returned)]
                unsafe {
                    super::flat_tree_search_avx2_entry(tree, &p, lb, &mut v_dist, &mut v_idx)
                };
                assert_eq!((s_dist, s_idx), (v_dist, v_idx), "mismatch at i={i}");
            }
        }
    }
}
