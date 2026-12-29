use pumpkin_data::loaded_tags::{self, Ids};
use pumpkin_data::structures::{
    ConcentricRingsStructurePlacement, FrequencyReductionMethod, RandomSpreadStructurePlacement,
    SpreadType, StructurePlacement, StructurePlacementCalculator, StructurePlacementType,
    StructureSet,
};
use pumpkin_util::{
    math::floor_div,
    random::{
        RandomGenerator, RandomImpl, get_large_feature_seed, get_large_feature_with_salt,
        get_region_seed, legacy_rand::LegacyRand,
    },
};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};

use crate::biome::{BiomeSupplier, MultiNoiseBiomeSupplier};
use crate::generation::noise::router::{
    multi_noise_sampler::MultiNoiseSampler, proto_noise_router::ProtoMultiNoiseRouter,
};
use dashmap::DashMap;
use pumpkin_data::structures::StructureKeys;

use super::structures::StructurePosition;

type StrongholdChunks = Option<Vec<(i32, i32)>>;
type CachedStructureStart = Arc<once_cell::sync::OnceCell<Option<StructurePosition>>>;

/// stronghold lookup.
pub enum StrongholdLayout<'a> {
    Pending,
    Ready(&'a [(i32, i32)]),
    Failed,
}

/// A thread-safe global cache for structures that require world-wide placement calculations
/// rather than localized chunk-based math (e.g., Strongholds using Concentric Rings).
///
/// This prevents chunk generation deadlocks by allowing chunks to query a pre-calculated
/// mathematical layout in `O(1)` time instead of triggering cascading chunk loads.
pub struct GlobalStructureCache {
    /// A cached list of mathematically predicted (`chunk_x`, `chunk_z`) coordinates.
    /// Set even when the search panics, so waiting readers wake up and fail.
    stronghold_chunks: Arc<OnceLock<StrongholdChunks>>,
    /// The ring search that fills `stronghold_chunks`, started once by
    /// [`Self::ensure_strongholds_generated`]; readers then wait for it.
    stronghold_job: Option<StrongholdJob>,
    stronghold_job_started: Once,
    stronghold_bounds: OnceLock<StrongholdRingBounds>,
    /// See [`Self::preferred_biomes`].
    preferred_biomes: OnceLock<Ids>,
    structure_starts: StructureStartCache,
}

/// Memoized structure starts, keyed by (structure, start chunk x, start chunk z). Only valid
/// for the terrain and biome source they were computed against.
#[derive(Default)]
pub struct StructureStartCache {
    /// What chunk generation found. Kept past a reload: generated chunks refer to these starts.
    starts: OnceLock<DashMap<(StructureKeys, i32, i32), CachedStructureStart>>,
    /// What searches such as `/locate` found ahead of it (vanilla `StructureCheck.featureChecks`).
    checks: Mutex<StructureChecks>,
}

/// Whether structures can start in the chunks searched since the tags were last loaded.
#[derive(Default)]
struct StructureChecks {
    /// The [`loaded_tags::load_count`] they were checked at.
    tag_load: u64,
    can_start: FxHashMap<(StructureKeys, i32, i32), bool>,
}

#[derive(Clone, Copy)]
pub(crate) struct StructureStartLookup<'a> {
    cache: &'a StructureStartCache,
    failed: &'a std::cell::Cell<bool>,
}

impl StructureStartCache {
    pub(crate) const fn lookup<'a>(
        &'a self,
        failed: &'a std::cell::Cell<bool>,
    ) -> StructureStartLookup<'a> {
        StructureStartLookup {
            cache: self,
            failed,
        }
    }

    #[cfg(test)]
    pub fn get_or_compute(
        &self,
        key: StructureKeys,
        x: i32,
        z: i32,
        compute: impl FnOnce() -> Option<StructurePosition>,
    ) -> Option<StructurePosition> {
        self.lookup(&std::cell::Cell::new(false))
            .get_or_compute(key, x, z, compute)
    }
}

impl StructureStartLookup<'_> {
    pub(crate) const fn failed(self) -> bool {
        self.failed.get()
    }

    /// Whether the structure starts in the chunk, if that was already computed.
    pub fn is_start(&self, key: StructureKeys, chunk_x: i32, chunk_z: i32) -> Option<bool> {
        let cache = self.cache.starts.get()?;
        let start = cache.get(&(key, chunk_x, chunk_z))?;
        start.get().map(Option::is_some)
    }

    /// Whether the structure starts in the chunk or, before that is generated, can start there.
    /// Kept apart from the starts, so chunks generated after a reload check the tags of that time.
    pub fn can_start(
        &self,
        key: StructureKeys,
        chunk_x: i32,
        chunk_z: i32,
        compute: impl FnOnce() -> bool,
    ) -> bool {
        if let Some(is_start) = self.is_start(key, chunk_x, chunk_z) {
            return is_start;
        }
        let lock = || {
            let checks = self.cache.checks.lock();
            checks.unwrap_or_else(PoisonError::into_inner)
        };
        let chunk = (key, chunk_x, chunk_z);
        let tag_load = loaded_tags::load_count();
        {
            let mut checks = lock();
            if checks.tag_load < tag_load {
                *checks = StructureChecks {
                    tag_load,
                    ..StructureChecks::default()
                };
            }
            if let Some(&can_start) = checks.can_start.get(&chunk) {
                return can_start;
            }
        }
        let can_start = compute();
        if !self.failed.get() {
            let mut checks = lock();
            // After another load, `compute` may have read tags that no longer apply.
            if checks.tag_load == tag_load {
                checks.can_start.insert(chunk, can_start);
            }
        }
        can_start
    }

    /// Returns the cached start, running `compute` on the first request.
    pub fn get_or_compute(
        &self,
        key: StructureKeys,
        chunk_x: i32,
        chunk_z: i32,
        compute: impl FnOnce() -> Option<StructurePosition>,
    ) -> Option<StructurePosition> {
        let cache = self.cache.starts.get_or_init(DashMap::new);
        let cache_key = (key, chunk_x, chunk_z);
        let start = cache.get(&cache_key).map_or_else(
            || cache.entry(cache_key).or_default().value().clone(),
            |cached| cached.value().clone(),
        );
        // A failed worker query used a substitute sample. Only cache definitive answers,
        // including a genuine absence. Other starts may reuse samples within this context.
        start
            .get_or_try_init(|| {
                let result = compute();
                if self.failed.get() {
                    Err(result)
                } else {
                    Ok(result)
                }
            })
            .cloned()
            .unwrap_or_else(std::convert::identity)
    }
}

struct StrongholdJob {
    seed: i64,
    placement: &'static ConcentricRingsStructurePlacement,
    multi_noise: Arc<ProtoMultiNoiseRouter>,
}

struct StrongholdRingBounds {
    min_radius_sq: i64,
    max_radius_sq: i64,
    tasks: Box<[RingTask]>,
    preferred_biomes: Ids,
    resolved: Box<[OnceLock<(i32, i32)>]>,
    fallback_router: OnceLock<Arc<ProtoMultiNoiseRouter>>,
}

#[derive(Clone, Copy)]
struct RingTask {
    initial_x: i32,
    initial_z: i32,
    fork_seed: u64,
}

impl GlobalStructureCache {
    /// Creates a new, empty global structure cache.
    #[must_use]
    pub fn new() -> Self {
        Self {
            stronghold_chunks: Arc::new(OnceLock::new()),
            stronghold_job: None,
            stronghold_job_started: Once::new(),
            stronghold_bounds: OnceLock::new(),
            preferred_biomes: OnceLock::new(),
            structure_starts: StructureStartCache::default(),
        }
    }

    /// Creates a cache whose stronghold ring positions are computed on a background thread
    /// once [`Self::ensure_strongholds_generated`] is first called.
    #[must_use]
    pub fn with_background_strongholds(
        seed: i64,
        placement: &'static ConcentricRingsStructurePlacement,
        multi_noise: &Arc<ProtoMultiNoiseRouter>,
    ) -> Self {
        Self {
            stronghold_job: Some(StrongholdJob {
                seed,
                placement,
                multi_noise: multi_noise.clone(),
            }),
            preferred_biomes: OnceLock::from(Self::load_preferred_biomes(placement)),
            ..Self::new()
        }
    }

    /// Starts the stronghold ring search if it has not started yet
    pub fn ensure_strongholds_generated(&self) {
        let Some(job) = &self.stronghold_job else {
            return;
        };
        self.stronghold_job_started.call_once(|| {
            let (seed, placement) = (job.seed, job.placement);
            let target = self.stronghold_chunks.clone();
            let router = job.multi_noise.clone();
            let biomes = self.preferred_biomes(placement).clone();
            let spawned = std::thread::Builder::new()
                .name("Stronghold-Rings".to_string())
                .spawn(move || {
                    let compute = || Self::calculate_strongholds(seed, placement, &router, &biomes);
                    // Global Rayon workers may block on this result, so the search must never
                    // run on that pool: use a private pool, or this thread alone if none can be built.
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        rayon::ThreadPoolBuilder::new()
                            .thread_name(|i| format!("Stronghold-Rings-{i}"))
                            .build()
                            .map_or_else(
                                |_| {
                                    Self::calculate_strongholds_sequential(
                                        seed, placement, &router, &biomes,
                                    )
                                },
                                |pool| pool.install(compute),
                            )
                    }));
                    if result.is_err() {
                        tracing::error!("Stronghold ring calculation panicked");
                    }
                    let _ = target.set(result.ok());
                });
            if let Err(err) = spawned {
                tracing::warn!("Failed to spawn stronghold ring thread, computing inline: {err}");
                // Sequential: the caller may be a pool worker that would otherwise steal a job
                // re-entering this `call_once`.
                let _ = self
                    .stronghold_chunks
                    .set(Some(Self::calculate_strongholds_sequential(
                        seed,
                        placement,
                        &job.multi_noise,
                        self.preferred_biomes(placement),
                    )));
            }
        });
    }

    /// Returns the stronghold ring positions, waiting for the background job if one is running.
    ///
    /// # Panics
    /// If the ring search panicked: no stronghold layout exists to generate against.
    pub fn get_stronghold_chunks(&self) -> &[(i32, i32)] {
        if self.stronghold_job.is_some() {
            self.ensure_strongholds_generated();
            return Self::computed(self.stronghold_chunks.wait().as_deref());
        }
        // Without a job the cell is only filled by `get_or_calculate_strongholds`, never with `None`.
        self.stronghold_chunks
            .get()
            .and_then(Option::as_deref)
            .unwrap_or_default()
    }

    /// Returns the stronghold ring positions without waiting.
    pub fn try_get_stronghold_chunks(&self) -> StrongholdLayout<'_> {
        self.ensure_strongholds_generated();
        match self.stronghold_chunks.get() {
            Some(Some(chunks)) => StrongholdLayout::Ready(chunks),
            Some(None) => StrongholdLayout::Failed,
            None if self.stronghold_job.is_some() => StrongholdLayout::Pending,
            None => StrongholdLayout::Ready(&[]),
        }
    }

    #[expect(
        clippy::panic,
        reason = "chunk generation catches the panic and reports a generation failure"
    )]
    fn computed(chunks: Option<&[(i32, i32)]>) -> &[(i32, i32)] {
        let Some(chunks) = chunks else {
            panic!("Stronghold ring calculation panicked, cannot place strongholds");
        };
        chunks
    }

    #[must_use]
    pub const fn structure_starts(&self) -> &StructureStartCache {
        &self.structure_starts
    }

    /// Calculates the 128 ring positions matching vanilla Minecraft's
    /// `ChunkGeneratorStructureState.generateRingPositions` exactly.
    #[must_use]
    pub fn calculate_strongholds(
        seed: i64,
        placement: &ConcentricRingsStructurePlacement,
        multi_noise: &ProtoMultiNoiseRouter,
        preferred_biomes: &[u16],
    ) -> Vec<(i32, i32)> {
        Self::ring_tasks(seed, placement)
            .into_par_iter()
            .panic_fuse()
            .map(|task| Self::search_ring(task, multi_noise, preferred_biomes))
            .collect()
    }

    /// Same as [`Self::calculate_strongholds`], but on the calling thread only.
    fn calculate_strongholds_sequential(
        seed: i64,
        placement: &ConcentricRingsStructurePlacement,
        multi_noise: &ProtoMultiNoiseRouter,
        preferred_biomes: &[u16],
    ) -> Vec<(i32, i32)> {
        Self::ring_tasks(seed, placement)
            .into_iter()
            .map(|task| Self::search_ring(task, multi_noise, preferred_biomes))
            .collect()
    }

    /// The biomes strongholds move to. Kept from the first use on, so that a data pack reload
    /// does not move the strongholds of a running world.
    fn preferred_biomes(&self, placement: &ConcentricRingsStructurePlacement) -> &Ids {
        self.preferred_biomes
            .get_or_init(|| Self::load_preferred_biomes(placement))
    }

    fn load_preferred_biomes(placement: &ConcentricRingsStructurePlacement) -> Ids {
        pumpkin_data::tag::get_tag_ids(
            pumpkin_data::tag::RegistryKey::WorldgenBiome,
            placement
                .preferred_biomes
                .strip_prefix('#')
                .unwrap_or(placement.preferred_biomes),
        )
        .unwrap_or_default()
    }

    fn ring_tasks(seed: i64, placement: &ConcentricRingsStructurePlacement) -> Vec<RingTask> {
        let distance_param = f64::from(placement.distance);
        let mut spread = placement.spread;
        let count = placement.count;

        let mut random = LegacyRand::from_seed(seed as u64);
        let mut angle = random.next_f64() * PI * 2.0;
        let mut position_in_circle = 0;
        let mut circle = 0;

        let mut tasks = Vec::with_capacity(count as usize);

        for i in 0..count {
            let dist = 4.0 * distance_param
                + distance_param * f64::from(circle) * 6.0
                + (random.next_f64() - 0.5) * (distance_param * 2.5);

            let initial_x = (angle.cos() * dist + 0.5).floor() as i32;
            let initial_z = (angle.sin() * dist + 0.5).floor() as i32;

            let fork_seed = random.next_i64() as u64;

            tasks.push(RingTask {
                initial_x,
                initial_z,
                fork_seed,
            });

            angle += (PI * 2.0) / f64::from(spread);
            position_in_circle += 1;

            if position_in_circle == spread {
                circle += 1;
                position_in_circle = 0;

                spread += 2 * spread / (circle + 1);
                spread = spread.min(count - i);
                angle += random.next_f64() * PI * 2.0;
            }
        }

        tasks
    }

    fn search_ring(
        task: RingTask,
        multi_noise: &ProtoMultiNoiseRouter,
        preferred_biomes: &[u16],
    ) -> (i32, i32) {
        let mut search_rng = LegacyRand::from_seed(task.fork_seed);
        let mut sampler = MultiNoiseSampler::generate(multi_noise);
        let noise_center_x = (task.initial_x << 2) + 2;
        let noise_center_z = (task.initial_z << 2) + 2;

        let mut result = None;
        let mut found = 0;

        for z in -28..=28 {
            for x in -28..=28 {
                let noise_x = noise_center_x + x;
                let noise_z = noise_center_z + z;
                let biome =
                    MultiNoiseBiomeSupplier::OVERWORLD.biome(noise_x, 0, noise_z, &mut sampler);
                if preferred_biomes.contains(&(biome.id as u16)) {
                    if result.is_none() || search_rng.next_bounded_i32(found + 1) == 0 {
                        result = Some((noise_x >> 2, noise_z >> 2));
                    }
                    found += 1;
                }
            }
        }

        result.unwrap_or((task.initial_x, task.initial_z))
    }

    fn stronghold_bounds(
        &self,
        seed: i64,
        placement: &ConcentricRingsStructurePlacement,
    ) -> &StrongholdRingBounds {
        self.stronghold_bounds.get_or_init(|| {
            let tasks = Self::ring_tasks(seed, placement);
            let min_radius_sq = tasks
                .iter()
                .map(|t| {
                    let dx = i64::from((t.initial_x.abs() - 7).max(0));
                    let dz = i64::from((t.initial_z.abs() - 7).max(0));
                    dx * dx + dz * dz
                })
                .min()
                .unwrap_or(0);
            let max_radius_sq = tasks
                .iter()
                .map(|t| {
                    let dx = i64::from(t.initial_x.abs() + 7);
                    let dz = i64::from(t.initial_z.abs() + 7);
                    dx * dx + dz * dz
                })
                .max()
                .unwrap_or(0);
            let resolved = (0..tasks.len()).map(|_| OnceLock::new()).collect();
            StrongholdRingBounds {
                min_radius_sq,
                max_radius_sq,
                tasks: tasks.into_boxed_slice(),
                preferred_biomes: self.preferred_biomes(placement).clone(),
                resolved,
                fallback_router: OnceLock::new(),
            }
        })
    }

    fn resolve_ring_task(
        &self,
        bounds: &StrongholdRingBounds,
        seed: i64,
        index: usize,
    ) -> (i32, i32) {
        *bounds.resolved[index].get_or_init(|| {
            let multi_noise = self.stronghold_job.as_ref().map_or_else(
                || {
                    bounds.fallback_router.get_or_init(|| {
                        let random_config = crate::GlobalRandomConfig::new(seed as u64, false);
                        let base = pumpkin_data::noise_router::BaseNoiseRouters::from_dimension(
                            &pumpkin_data::dimension::Dimension::OVERWORLD,
                        );
                        crate::generation::noise::router::proto_noise_router::ProtoNoiseRouters::generate(
                            base,
                            &random_config,
                        )
                        .multi_noise
                    })
                },
                |job| &job.multi_noise,
            );
            Self::search_ring(bounds.tasks[index], multi_noise, &bounds.preferred_biomes)
        })
    }

    /// Checks whether `(chunk_x, chunk_z)` is a stronghold start chunk, resolving only
    /// candidate ring tasks whose 15x15 search neighborhood overlaps `(chunk_x, chunk_z)`.
    pub fn is_stronghold_chunk(
        &self,
        seed: i64,
        placement: &ConcentricRingsStructurePlacement,
        chunk_x: i32,
        chunk_z: i32,
    ) -> bool {
        if let Some(Some(chunks)) = self.stronghold_chunks.get() {
            return chunks.contains(&(chunk_x, chunk_z));
        }

        let bounds = self.stronghold_bounds(seed, placement);
        let dist_sq =
            i64::from(chunk_x) * i64::from(chunk_x) + i64::from(chunk_z) * i64::from(chunk_z);
        if dist_sq < bounds.min_radius_sq || dist_sq > bounds.max_radius_sq {
            return false;
        }

        for (i, task) in bounds.tasks.iter().enumerate() {
            if (chunk_x - task.initial_x).abs() <= 7 && (chunk_z - task.initial_z).abs() <= 7 {
                let (sx, sz) = self.resolve_ring_task(bounds, seed, i);
                if sx == chunk_x && sz == chunk_z {
                    return true;
                }
            }
        }
        false
    }

    /// Appends all stronghold start chunks within `range` (Chebyshev distance) of
    /// `(chunk_x, chunk_z)` to `out`, lazily resolving only overlapping ring tasks.
    pub fn collect_strongholds_in_range(
        &self,
        seed: i64,
        placement: &ConcentricRingsStructurePlacement,
        chunk_x: i32,
        chunk_z: i32,
        range: i32,
        out: &mut Vec<(i32, i32)>,
    ) {
        if let Some(Some(chunks)) = self.stronghold_chunks.get() {
            for &(cx, cz) in chunks {
                if (cx - chunk_x).abs() <= range && (cz - chunk_z).abs() <= range {
                    out.push((cx, cz));
                }
            }
            return;
        }

        let bounds = self.stronghold_bounds(seed, placement);
        let max_dx = i64::from(chunk_x.abs() + range);
        let max_dz = i64::from(chunk_z.abs() + range);
        let min_dx = i64::from((chunk_x.abs() - range).max(0));
        let min_dz = i64::from((chunk_z.abs() - range).max(0));
        if max_dx * max_dx + max_dz * max_dz < bounds.min_radius_sq
            || min_dx * min_dx + min_dz * min_dz > bounds.max_radius_sq
        {
            return;
        }

        let task_range = 7 + range;
        for (i, task) in bounds.tasks.iter().enumerate() {
            if (chunk_x - task.initial_x).abs() <= task_range
                && (chunk_z - task.initial_z).abs() <= task_range
            {
                let (sx, sz) = self.resolve_ring_task(bounds, seed, i);
                if (sx - chunk_x).abs() <= range && (sz - chunk_z).abs() <= range {
                    out.push((sx, sz));
                }
            }
        }
    }

    #[must_use]
    pub fn calculate_strongholds_without_biomes(
        seed: i64,
        placement: &ConcentricRingsStructurePlacement,
    ) -> Vec<(i32, i32)> {
        let distance_param = f64::from(placement.distance);
        let mut spread = placement.spread;
        let count = placement.count;

        let mut random = LegacyRand::from_seed(seed as u64);
        let mut angle = random.next_f64() * PI * 2.0;
        let mut position_in_circle = 0;
        let mut circle = 0;

        let mut chunks = Vec::with_capacity(count as usize);

        for i in 0..count {
            let dist = 4.0 * distance_param
                + distance_param * f64::from(circle) * 6.0
                + (random.next_f64() - 0.5) * (distance_param * 2.5);

            let initial_x = (angle.cos() * dist + 0.5).floor() as i32;
            let initial_z = (angle.sin() * dist + 0.5).floor() as i32;

            chunks.push((initial_x, initial_z));

            angle += (PI * 2.0) / f64::from(spread);
            position_in_circle += 1;

            if position_in_circle == spread {
                circle += 1;
                position_in_circle = 0;

                spread += 2 * spread / (circle + 1);
                spread = spread.min(count - i);
                angle += random.next_f64() * PI * 2.0;
            }
        }

        chunks
    }

    /// Retrieves the list of chunk coordinates for Concentric Ring structures.
    /// If the cache is empty, it calculates the 128 ring positions.
    pub fn get_or_calculate_strongholds(
        &self,
        seed: i64,
        placement: &ConcentricRingsStructurePlacement,
        multi_noise: Option<&ProtoMultiNoiseRouter>,
    ) -> &[(i32, i32)] {
        if self.stronghold_job.is_some() {
            return self.get_stronghold_chunks();
        }
        // A panic here leaves the cell empty, so the next caller retries instead of waiting.
        self.stronghold_chunks.get_or_init(|| {
            let biomes = self.preferred_biomes(placement);
            Some(multi_noise.map_or_else(
                || {
                    let random_config = crate::GlobalRandomConfig::new(seed as u64, false);
                    let base = pumpkin_data::noise_router::BaseNoiseRouters::from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                    let base_router = crate::generation::noise::router::proto_noise_router::ProtoNoiseRouters::generate(base, &random_config);
                    Self::calculate_strongholds(seed, placement, &base_router.multi_noise, biomes)
                },
                |multi_noise| Self::calculate_strongholds(seed, placement, multi_noise, biomes),
            ))
        }).as_deref().unwrap_or_default()
    }
}

impl Default for GlobalStructureCache {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use]
pub fn should_generate_structure(
    placement: &StructurePlacement,
    calculator: &StructurePlacementCalculator,
    chunk_x: i32,
    chunk_z: i32,
    global_cache: &GlobalStructureCache,
) -> bool {
    is_start_chunk(
        &placement.placement_type,
        calculator,
        chunk_x,
        chunk_z,
        placement.salt,
        global_cache,
    ) && apply_frequency_reduction(
        placement.frequency_reduction_method,
        calculator.seed,
        chunk_x,
        chunk_z,
        placement.salt,
        placement.frequency.unwrap_or(1.0),
    ) && !placement.exclusion_zone.as_ref().is_some_and(|zone| {
        let set_name = zone
            .other_set
            .strip_prefix("minecraft:")
            .unwrap_or(zone.other_set);
        StructureSet::get(set_name).is_some_and(|set| {
            (chunk_x - zone.chunk_count..=chunk_x + zone.chunk_count).any(|x| {
                (chunk_z - zone.chunk_count..=chunk_z + zone.chunk_count).any(|z| {
                    should_generate_structure(&set.placement, calculator, x, z, global_cache)
                })
            })
        })
    })
}

fn apply_frequency_reduction(
    method: Option<FrequencyReductionMethod>,
    seed: i64,
    chunk_x: i32,
    chunk_z: i32,
    salt: u32,
    frequency: f32,
) -> bool {
    if frequency >= 1.0 {
        return true;
    }

    let method = method.unwrap_or(FrequencyReductionMethod::Default);
    should_generate_frequency(method, seed, chunk_x, chunk_z, salt, frequency)
}

fn should_generate_frequency(
    method: FrequencyReductionMethod,
    seed: i64,
    chunk_x: i32,
    chunk_z: i32,
    salt: u32,
    frequency: f32,
) -> bool {
    match method {
        FrequencyReductionMethod::Default => {
            let region_seed = get_large_feature_with_salt(seed, chunk_x, chunk_z, salt as i32);
            let mut random = LegacyRand::from_seed(region_seed);
            random.next_f32() < frequency
        }
        FrequencyReductionMethod::LegacyType1 => {
            let x = chunk_x >> 4;
            let z = chunk_z >> 4;
            let mut random = LegacyRand::from_seed((i64::from(x ^ (z << 4)) ^ seed) as u64);
            random.next_i32();
            random.next_bounded_i32((1.0 / frequency) as i32) == 0
        }
        FrequencyReductionMethod::LegacyType2 => {
            let region_seed = get_large_feature_with_salt(seed, chunk_x, chunk_z, 10387320);
            let mut random = LegacyRand::from_seed(region_seed);
            random.next_f32() < frequency
        }
        FrequencyReductionMethod::LegacyType3 => {
            let feature_seed = get_large_feature_seed(seed as u64, chunk_x, chunk_z);
            let mut random = LegacyRand::from_seed(feature_seed);
            random.next_f64() < f64::from(frequency)
        }
    }
}

fn is_start_chunk(
    placement_type: &StructurePlacementType,
    calculator: &StructurePlacementCalculator,
    chunk_x: i32,
    chunk_z: i32,
    salt: u32,
    global_cache: &GlobalStructureCache,
) -> bool {
    match placement_type {
        StructurePlacementType::RandomSpread(placement) => {
            is_start_chunk_random_spread(placement, calculator, chunk_x, chunk_z, salt)
        }
        StructurePlacementType::ConcentricRings(placement) => {
            global_cache.is_stronghold_chunk(calculator.seed, placement, chunk_x, chunk_z)
        }
    }
}

/// Predicts the exact chunk (X, Z) where a structure will attempt to spawn in a given Region (rx, rz).
#[must_use]
pub fn get_structure_chunk_in_region(
    placement: &RandomSpreadStructurePlacement,
    seed: i64,
    rx: i32,
    rz: i32,
    salt: u32,
) -> (i32, i32) {
    let region_seed = get_region_seed(seed as u64, rx, rz, salt);
    let mut random = RandomGenerator::Legacy(LegacyRand::from_seed(region_seed));

    let bound = placement.spacing - placement.separation;
    let spread_type = placement.spread_type.unwrap_or(SpreadType::Linear);

    let rand_x = spread_type.get(&mut random, bound);
    let rand_z = spread_type.get(&mut random, bound);

    (
        rx * placement.spacing + rand_x,
        rz * placement.spacing + rand_z,
    )
}

fn get_start_chunk_random_spread(
    placement: &RandomSpreadStructurePlacement,
    seed: i64,
    chunk_x: i32,
    chunk_z: i32,
    salt: u32,
) -> (i32, i32) {
    // 1. Find the region
    let rx = floor_div(chunk_x, placement.spacing);
    let rz = floor_div(chunk_z, placement.spacing);

    // 2. Get the structure chunk for that region
    get_structure_chunk_in_region(placement, seed, rx, rz, salt)
}

fn is_start_chunk_random_spread(
    placement: &RandomSpreadStructurePlacement,
    calculator: &StructurePlacementCalculator,
    chunk_x: i32,
    chunk_z: i32,
    salt: u32,
) -> bool {
    let pos = get_start_chunk_random_spread(placement, calculator.seed, chunk_x, chunk_z, salt);
    (chunk_x == pos.0) && (chunk_z == pos.1)
}
#[cfg(test)]
mod tests {
    use pumpkin_data::structures::{
        RandomSpreadStructurePlacement, StructurePlacementCalculator, StructureSet,
    };
    use pumpkin_util::random::{
        RandomGenerator, RandomImpl, get_region_seed, legacy_rand::LegacyRand,
    };

    use crate::generation::structure::placement::{
        GlobalStructureCache, apply_frequency_reduction, get_start_chunk_random_spread,
        is_start_chunk, should_generate_structure,
    };

    #[test]
    fn concurrent_structure_requests_share_computation() {
        use std::sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        };
        use std::time::Duration;

        let cache = GlobalStructureCache::new();
        let requests = Barrier::new(8);
        let computations = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    requests.wait();
                    cache.structure_starts().get_or_compute(
                        pumpkin_data::structures::StructureKeys::AncientCity,
                        0,
                        0,
                        || {
                            computations.fetch_add(1, Ordering::Relaxed);
                            std::thread::sleep(Duration::from_millis(20));
                            None
                        },
                    );
                });
            }
        });
        assert_eq!(computations.load(Ordering::Relaxed), 1);
        cache.structure_starts().get_or_compute(
            pumpkin_data::structures::StructureKeys::AncientCity,
            0,
            0,
            || {
                computations.fetch_add(1, Ordering::Relaxed);
                None
            },
        );
        assert_eq!(computations.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_check_during_a_tag_load_is_not_kept() {
        let cache = GlobalStructureCache::new();
        let failed = std::cell::Cell::new(false);
        let starts = cache.structure_starts().lookup(&failed);
        let key = pumpkin_data::structures::StructureKeys::Igloo;
        let load = || pumpkin_data::loaded_tags::load(std::collections::HashMap::new());

        assert!(!starts.can_start(key, 0, 0, || {
            load();
            // Another search, already with the new tags.
            assert!(starts.can_start(key, 1, 0, || true));
            false
        }));
        assert!(starts.can_start(key, 0, 0, || true));
        load();
        assert!(!starts.can_start(key, 0, 0, || false));
    }

    #[test]
    fn get_start_chunk_random() {
        let region_seed = get_region_seed(123, 1, 1, 14357620);
        let mut random = RandomGenerator::Legacy(LegacyRand::from_seed(region_seed));
        assert_eq!(random.next_bounded_i32(32 - 8), 8);
    }

    #[test]
    fn get_start_chunk() {
        let random = RandomSpreadStructurePlacement {
            spacing: 32,
            separation: 8,
            spread_type: None,
        };
        let (x, z) = get_start_chunk_random_spread(&random, 123, 1, 1, 14357620);
        assert_eq!(x, 5);
        assert_eq!(z, 4);
    }

    #[test]
    fn pillager_outposts_respect_the_village_exclusion_zone() {
        let seed = 0;
        let calculator = StructurePlacementCalculator::new(seed);
        let cache = GlobalStructureCache::new();
        let outposts = &StructureSet::PILLAGER_OUTPOSTS;
        let villages = &StructureSet::VILLAGES;
        let excluded = (-1002, -595);
        assert!(is_start_chunk(
            &outposts.placement.placement_type,
            &calculator,
            excluded.0,
            excluded.1,
            outposts.placement.salt,
            &cache,
        ));
        assert!(apply_frequency_reduction(
            outposts.placement.frequency_reduction_method,
            seed,
            excluded.0,
            excluded.1,
            outposts.placement.salt,
            outposts.placement.frequency.unwrap(),
        ));
        assert!((-10..=10).any(|dx| {
            (-10..=10).any(|dz| {
                is_start_chunk(
                    &villages.placement.placement_type,
                    &calculator,
                    excluded.0 + dx,
                    excluded.1 + dz,
                    villages.placement.salt,
                    &cache,
                )
            })
        }));

        assert!(!should_generate_structure(
            &outposts.placement,
            &calculator,
            excluded.0,
            excluded.1,
            &cache,
        ));
    }
}
