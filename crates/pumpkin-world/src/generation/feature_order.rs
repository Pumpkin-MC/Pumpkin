use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use pumpkin_data::chunk::Biome;
use pumpkin_data::placed_feature::PlacedFeature;
use rustc_hash::FxHashSet;

// The order of biomes in this array is used by FeatureSorter to break ties between otherwise independent features.
const OVERWORLD_BIOMES: &[&Biome] = &[
    &Biome::MUSHROOM_FIELDS,
    &Biome::DEEP_FROZEN_OCEAN,
    &Biome::FROZEN_OCEAN,
    &Biome::DEEP_COLD_OCEAN,
    &Biome::COLD_OCEAN,
    &Biome::DEEP_OCEAN,
    &Biome::OCEAN,
    &Biome::DEEP_LUKEWARM_OCEAN,
    &Biome::LUKEWARM_OCEAN,
    &Biome::WARM_OCEAN,
    &Biome::STONY_SHORE,
    &Biome::SWAMP,
    &Biome::MANGROVE_SWAMP,
    &Biome::SNOWY_SLOPES,
    &Biome::SNOWY_PLAINS,
    &Biome::SNOWY_BEACH,
    &Biome::WINDSWEPT_GRAVELLY_HILLS,
    &Biome::GROVE,
    &Biome::WINDSWEPT_HILLS,
    &Biome::SNOWY_TAIGA,
    &Biome::WINDSWEPT_FOREST,
    &Biome::TAIGA,
    &Biome::PLAINS,
    &Biome::MEADOW,
    &Biome::BEACH,
    &Biome::FOREST,
    &Biome::OLD_GROWTH_SPRUCE_TAIGA,
    &Biome::FLOWER_FOREST,
    &Biome::BIRCH_FOREST,
    &Biome::DARK_FOREST,
    &Biome::PALE_GARDEN,
    &Biome::SAVANNA_PLATEAU,
    &Biome::SAVANNA,
    &Biome::JUNGLE,
    &Biome::BADLANDS,
    &Biome::DESERT,
    &Biome::WOODED_BADLANDS,
    &Biome::JAGGED_PEAKS,
    &Biome::STONY_PEAKS,
    &Biome::FROZEN_RIVER,
    &Biome::RIVER,
    &Biome::ICE_SPIKES,
    &Biome::DAPPLED_FOREST,
    &Biome::OLD_GROWTH_PINE_TAIGA,
    &Biome::SUNFLOWER_PLAINS,
    &Biome::OLD_GROWTH_BIRCH_FOREST,
    &Biome::SPARSE_JUNGLE,
    &Biome::BAMBOO_JUNGLE,
    &Biome::ERODED_BADLANDS,
    &Biome::WINDSWEPT_SAVANNA,
    &Biome::CHERRY_GROVE,
    &Biome::FROZEN_PEAKS,
    &Biome::DRIPSTONE_CAVES,
    &Biome::LUSH_CAVES,
    &Biome::SULFUR_CAVES,
    &Biome::DEEP_DARK,
    &Biome::ICE_CAVES,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FeatureData {
    step: usize,
    encounter_index: usize,
    feature: PlacedFeature,
}

impl Ord for FeatureData {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.step, self.encounter_index, self.feature).cmp(&(
            other.step,
            other.encounter_index,
            other.feature,
        ))
    }
}

impl PartialOrd for FeatureData {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

const NETHER_BIOMES: &[&Biome] = &[
    &Biome::NETHER_WASTES,
    &Biome::SOUL_SAND_VALLEY,
    &Biome::CRIMSON_FOREST,
    &Biome::WARPED_FOREST,
    &Biome::BASALT_DELTAS,
];

const END_BIOMES: &[&Biome] = &[
    &Biome::THE_END,
    &Biome::END_HIGHLANDS,
    &Biome::END_MIDLANDS,
    &Biome::SMALL_END_ISLANDS,
    &Biome::END_BARRENS,
];

static OVERWORLD_FEATURES_PER_STEP: LazyLock<Vec<Vec<PlacedFeature>>> =
    LazyLock::new(|| sort_features_per_step(OVERWORLD_BIOMES));
static NETHER_FEATURES_PER_STEP: LazyLock<Vec<Vec<PlacedFeature>>> =
    LazyLock::new(|| sort_features_per_step(NETHER_BIOMES));
static END_FEATURES_PER_STEP: LazyLock<Vec<Vec<PlacedFeature>>> =
    LazyLock::new(|| sort_features_per_step(END_BIOMES));
const VOID_BIOMES: &[&Biome] = &[&Biome::THE_VOID];
static VOID_FEATURES_PER_STEP: LazyLock<Vec<Vec<PlacedFeature>>> =
    LazyLock::new(|| sort_features_per_step(VOID_BIOMES));

pub(super) struct FeatureSelection {
    groups: Vec<FeatureGroup>,
}

struct FeatureGroup {
    biomes: Vec<&'static Biome>,
    order: &'static [Vec<PlacedFeature>],
}

impl FeatureSelection {
    pub(super) fn new(ids: impl Iterator<Item = u8>) -> Self {
        let mut present = [false; 256];
        for biome in ids.filter_map(crate::biome::worldgen_biome) {
            present[usize::from(biome.id)] = true;
        }

        // A donor can come from another dimension. Resolve the active lists once per chunk.
        let mut groups = Vec::new();
        for (source, order) in [
            (OVERWORLD_BIOMES, &OVERWORLD_FEATURES_PER_STEP),
            (NETHER_BIOMES, &NETHER_FEATURES_PER_STEP),
            (END_BIOMES, &END_FEATURES_PER_STEP),
            (VOID_BIOMES, &VOID_FEATURES_PER_STEP),
        ] {
            let biomes: Vec<_> = source
                .iter()
                .copied()
                .filter(|biome| present[usize::from(biome.id)])
                .collect();
            if !biomes.is_empty() {
                groups.push(FeatureGroup { biomes, order });
            }
        }
        Self { groups }
    }

    pub(super) fn select(&self, step: usize) -> Vec<(usize, PlacedFeature)> {
        let mut result = Vec::new();
        let mut selected = FxHashSet::default();
        for group in &self.groups {
            let Some(order) = group.order.get(step) else {
                continue;
            };
            selected.clear();
            for biome in &group.biomes {
                if let Some(features) = biome.features.get(step) {
                    selected.extend(features.iter().copied());
                }
            }
            if selected.is_empty() {
                continue;
            }
            // First list wins for shared features. Never renumber the remaining decorator seeds.
            for (_, feature) in &result {
                selected.remove(feature);
            }
            result.extend(
                order
                    .iter()
                    .copied()
                    .enumerate()
                    .filter(|(_, feature)| selected.contains(feature)),
            );
        }
        result
    }
}

fn sort_features_per_step(biomes: &[&Biome]) -> Vec<Vec<PlacedFeature>> {
    let mut feature_indices = HashMap::new();
    let mut edges: BTreeMap<FeatureData, BTreeSet<FeatureData>> = BTreeMap::new();
    let mut max_steps = 0;

    for biome in biomes {
        max_steps = max_steps.max(biome.features.len());
        let mut biome_features = Vec::new();

        for (step, features) in biome.features.iter().enumerate() {
            for &feature in *features {
                let next_index = feature_indices.len();
                let encounter_index = *feature_indices.entry(feature).or_insert(next_index);
                let data = FeatureData {
                    step,
                    encounter_index,
                    feature,
                };
                edges.entry(data).or_default();
                biome_features.push(data);
            }
        }

        for pair in biome_features.windows(2) {
            edges.entry(pair[0]).or_default().insert(pair[1]);
        }
    }

    let mut discovered = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut sorted = Vec::with_capacity(edges.len());
    for &feature in edges.keys() {
        visit_feature(feature, &edges, &mut discovered, &mut visiting, &mut sorted);
    }
    sorted.reverse();

    let mut per_step = vec![Vec::new(); max_steps];
    for feature in sorted {
        per_step[feature.step].push(feature.feature);
    }
    per_step
}

fn visit_feature(
    feature: FeatureData,
    edges: &BTreeMap<FeatureData, BTreeSet<FeatureData>>,
    discovered: &mut BTreeSet<FeatureData>,
    visiting: &mut BTreeSet<FeatureData>,
    sorted: &mut Vec<FeatureData>,
) {
    if discovered.contains(&feature) {
        return;
    }
    assert!(
        visiting.insert(feature),
        "feature order cycle contains {feature:?}"
    );
    if let Some(next_features) = edges.get(&feature) {
        for &next in next_features {
            visit_feature(next, edges, discovered, visiting, sorted);
        }
    }
    visiting.remove(&feature);
    discovered.insert(feature);
    sorted.push(feature);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select_features(ids: &[u8], step: usize) -> Vec<(usize, PlacedFeature)> {
        FeatureSelection::new(ids.iter().copied()).select(step)
    }

    #[test]
    fn dry_grass_uses_vanilla_global_feature_index() {
        let step = &OVERWORLD_FEATURES_PER_STEP[9];
        assert_eq!(
            step.iter()
                .position(|feature| *feature == PlacedFeature::PatchDryGrassDesert),
            Some(72)
        );
        assert_eq!(
            step.iter()
                .position(|feature| *feature == PlacedFeature::PatchDryGrassBadlands),
            Some(74)
        );
        assert_eq!(
            step.iter()
                .position(|feature| *feature == PlacedFeature::TreesJungle),
            Some(10)
        );
    }

    #[test]
    fn biome_selection_keeps_global_indices_and_order() {
        let selected = select_features(&[Biome::SAVANNA.id, Biome::DESERT.id], 9);
        assert!(selected.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(selected.contains(&(72, PlacedFeature::PatchDryGrassDesert)));
        assert!(
            !selected
                .iter()
                .any(|(_, feature)| { *feature == PlacedFeature::PatchDryGrassBadlands })
        );

        let savanna_grass = selected
            .iter()
            .find(|(_, feature)| *feature == PlacedFeature::PatchGrassSavanna)
            .expect("savanna grass must be selected");
        assert_eq!(savanna_grass.0, 15);
    }

    #[test]
    fn selection_deduplicates_biomes_from_neighbor_chunks() {
        let once = select_features(&[Biome::DESERT.id], 9);
        let repeated = select_features(&[Biome::DESERT.id, Biome::DESERT.id, Biome::DESERT.id], 9);
        assert_eq!(once, repeated);
    }

    #[test]
    fn non_overworld_selection_preserves_local_indexing() {
        let selected = select_features(&[Biome::NETHER_WASTES.id], 9);
        assert!(!selected.is_empty());
        assert!(
            selected
                .iter()
                .enumerate()
                .all(|(index, (feature_index, _))| index == *feature_index)
        );
    }

    #[test]
    fn custom_biome_gets_the_features_it_is_bound_to() {
        crate::biome::custom::register(238, "pumpkin_test:bound");
        crate::biome::custom::register(239, "pumpkin_test:unbound");
        assert!(crate::biome::custom::set_features_from(
            "pumpkin_test:bound",
            &Biome::CHERRY_GROVE
        ));
        for step in 0..OVERWORLD_FEATURES_PER_STEP.len() {
            assert_eq!(
                select_features(&[238], step),
                select_features(&[Biome::CHERRY_GROVE.id], step)
            );
            assert!(select_features(&[239], step).is_empty());
        }

        // A nether biome's features don't replace the ones of the overworld biome next to it.
        crate::biome::custom::register(237, "pumpkin_test:nether_bound");
        assert!(crate::biome::custom::set_features_from(
            "pumpkin_test:nether_bound",
            &Biome::CRIMSON_FOREST
        ));
        for step in 0..OVERWORLD_FEATURES_PER_STEP.len() {
            let mixed = select_features(&[Biome::PLAINS.id, 237], step);
            let plains = select_features(&[Biome::PLAINS.id], step);
            assert!(mixed.starts_with(&plains));
            for (index, feature) in select_features(&[Biome::CRIMSON_FOREST.id], step) {
                let expected = plains
                    .iter()
                    .find(|pair| pair.1 == feature)
                    .copied()
                    .unwrap_or((index, feature));
                assert!(mixed.contains(&expected));
            }
            if step == 9 {
                for mushroom in [
                    PlacedFeature::BrownMushroomNormal,
                    PlacedFeature::RedMushroomNormal,
                ] {
                    assert_eq!(mixed.iter().filter(|pair| pair.1 == mushroom).count(), 1);
                }
            }
        }
    }
}
