//! Fabric API's `BiomeModifications` for code mods: what `create(id).add(phase, selector,
//! modifier)` registers, run as Fabric's `BiomeModificationImpl.finalizeWorldGen` does once the
//! biomes are installed: by phase, then by the modification's id, over each biome the selector
//! picks, the modifier adding and removing placed features of its generation settings.

use super::{MODULE, Object, add, argument, constant};
use pumpkin_hybrid_compat::aot::general_runtime::{array_list, list_push};
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

/// `GenerationStep.Decoration` in ordinal order.
const STEPS: [&str; 11] = [
    "RAW_GENERATION",
    "LAKES",
    "LOCAL_MODIFICATIONS",
    "UNDERGROUND_STRUCTURES",
    "SURFACE_STRUCTURES",
    "STRONGHOLDS",
    "UNDERGROUND_ORES",
    "UNDERGROUND_DECORATION",
    "FLUID_SPRINGS",
    "VEGETAL_DECORATION",
    "TOP_LAYER_MODIFICATION",
];

/// `ModificationPhase` in ordinal order.
const PHASES: [&str; 4] = ["ADDITIONS", "REMOVALS", "REPLACEMENTS", "POST_PROCESSING"];

/// Which biomes a modification's selector picks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Selector {
    All,
    /// `foundInOverworld`, `foundInTheNether` and `foundInTheEnd`.
    Dimension(&'static str),
}

/// A selector: the server's, or the mod's predicate (a lambda word).
#[derive(Clone, Copy)]
enum Picks {
    Server(Selector),
    Mod(i64),
}

#[derive(Clone)]
enum Action {
    Callback(i64),
    AddFeature(usize, String),
}

/// One `add(phase, selector, modifier)` or `addFeature(selector, step, key)` of a modification.
#[derive(Clone)]
struct Entry {
    phase: usize,
    picks: Picks,
    action: Action,
}

static MODIFICATIONS: Mutex<Vec<(String, Vec<Entry>)>> = Mutex::new(Vec::new());

/// The placed features the modifiers add and remove: (biome, step, placed feature id).
static CHANGES: Mutex<(Vec<(u8, usize, String)>, Vec<(u8, usize, String)>)> =
    Mutex::new((Vec::new(), Vec::new()));

pub(super) fn serve(
    (class, name): (&str, &str),
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let modification = |index: usize| add(Object::BiomeModification(index));
    let answer = match (class, name) {
        ("BiomeModifications", "create") => match argument(arguments[0]) {
            Some(Object::Identifier(id)) => {
                let mut all = MODIFICATIONS.lock().unwrap_or_else(PoisonError::into_inner);
                all.push((id, Vec::new()));
                Some(modification(all.len() - 1))
            }
            _ => None,
        },
        ("BiomeModification", "add") => (|| {
            let Some(Object::BiomeModification(index)) = this.clone() else {
                return None;
            };
            let Some(Object::Phase(phase)) = argument(arguments[0]) else {
                return None;
            };
            let picks = match argument(arguments[1]) {
                Some(Object::BiomeSelector(selector)) => Picks::Server(selector),
                None if arguments[1] != 0 => Picks::Mod(arguments[1]),
                _ => return None,
            };
            let entry = Entry {
                phase,
                picks,
                action: Action::Callback(arguments[2]),
            };
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            MODIFICATIONS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_mut(index)?
                .1
                .push(entry);
            Some(modification(index))
        })(),
        ("BiomeModifications", "addFeature") => (|| {
            let picks = match argument(arguments[0]) {
                Some(Object::BiomeSelector(selector)) => Picks::Server(selector),
                None if arguments[0] != 0 => Picks::Mod(arguments[0]),
                _ => return None,
            };
            let Some(Object::Step(step)) = argument(arguments[1]) else {
                return None;
            };
            let Some(Object::ResourceKey(id) | Object::Identifier(id)) = argument(arguments[2])
            else {
                return None;
            };
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            MODIFICATIONS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((
                    format!("fabric:add_feature:{id}"),
                    vec![Entry {
                        phase: 0,
                        picks,
                        action: Action::AddFeature(step, id),
                    }],
                ));
            Some(0)
        })(),
        ("ModificationPhase", field) if field.starts_with("static.") => {
            let phase = PHASES.iter().position(|p| *p == &field[7..])?;
            Some(constant(Object::Phase(phase), |known| {
                matches!(known, Object::Phase(other) if *other == phase)
            }))
        }
        ("BiomeSelectors", "all") => Some(selector(Selector::All)),
        ("BiomeSelectors", "foundInOverworld") => Some(selector(Selector::Dimension("overworld"))),
        ("BiomeSelectors", "foundInTheNether") => Some(selector(Selector::Dimension("the_nether"))),
        ("BiomeSelectors", "foundInTheEnd") => Some(selector(Selector::Dimension("the_end"))),
        ("GenerationStep$Decoration", field) if field.starts_with("static.") => {
            let step = STEPS.iter().position(|s| *s == &field[7..])?;
            Some(constant(Object::Step(step), |known| {
                matches!(known, Object::Step(other) if *other == step)
            }))
        }
        ("GenerationStep$Decoration", "ordinal") => match this? {
            Object::Step(step) => Some(step as i64),
            _ => None,
        },
        // A placed feature of the mod's own feature object with no placement modifiers, which
        // a generator keeps for the modifiers to add.
        ("PlacementUtils", "inlinePlaced")
            if pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[1])
                .is_some_and(|modifiers| modifiers.is_empty()) =>
        {
            Some(add(Object::InlinePlaced(arguments[0])))
        }
        // What a selector or a modifier reads of a biome: its placed features by step, as the
        // modifications so far leave them.
        ("BiomeSelectionContext", "getBiome") => match this? {
            Object::BiomeSelection(biome) => Some(add(Object::Biome(biome))),
            _ => None,
        },
        ("BiomeSelectionContext", "hasTag") => {
            let (Some(Object::BiomeSelection(biome)), Some(Object::Tag("minecraft:worldgen/biome", tag))) =
                (this, argument(arguments[0]))
            else {
                return None;
            };
            let has = pumpkin_data::biome_tags::get(&tag)
                .is_some_and(|found| found.ids.iter().any(|&id| u8::try_from(id).ok() == Some(biome)));
            Some(i64::from(has))
        }
        ("BiomeSelectionContext", "getPlacedFeatureKey") => match argument(arguments[0])? {
            Object::Placed(id) => Some(add(Object::ResourceKey(id))),
            _ => None,
        },
        ("Biome", "getGenerationSettings") => match this? {
            Object::Biome(biome) => Some(add(Object::BiomeSettings(biome))),
            _ => None,
        },
        ("BiomeGenerationSettings", "features") => match this? {
            Object::BiomeSettings(biome) => (|| {
                let list = array_list()?;
                for step in current_features(biome)? {
                    list_push(list, add(Object::FeatureSet(Rc::new(step))))?;
                }
                Some(list)
            })(),
            _ => None,
        },
        ("HolderSet" | "HolderSet$Named" | "HolderSet$Direct", "size")
            if matches!(this, Some(Object::FeatureSet(_))) =>
        {
            let Some(Object::FeatureSet(ids)) = this else { return None };
            Some(ids.len() as i64)
        }
        ("HolderSet" | "HolderSet$Named" | "HolderSet$Direct", "get")
            if matches!(this, Some(Object::FeatureSet(_))) =>
        {
            let Some(Object::FeatureSet(ids)) = this else { return None };
            let id = ids.get(usize::try_from(arguments[0]).ok()?)?.clone();
            Some(add(Object::PlacedHolder(id)))
        }
        ("Holder" | "Holder$Reference", "value") if matches!(this, Some(Object::PlacedHolder(_))) => {
            let Some(Object::PlacedHolder(id)) = this else { return None };
            Some(add(Object::Placed(id)))
        }
        ("Holder" | "Holder$Reference", "isBound") if matches!(this, Some(Object::PlacedHolder(_))) => {
            Some(1)
        }
        ("PlacedFeature", "instanceof") => Some(matches!(this, Some(Object::Placed(_))).into()),
        ("BiomeModificationContext", "getGenerationSettings") => match this? {
            Object::BiomeModificationContext(biome) => Some(add(Object::GenerationSettings(biome))),
            _ => None,
        },
        ("BiomeModificationContext$GenerationSettingsContext", "addFeature" | "removeFeature") => {
            (|| {
                let Some(Object::GenerationSettings(biome)) = this.clone() else {
                    return None;
                };
                let (Some(Object::Step(step)), Some(Object::ResourceKey(id))) =
                    (argument(arguments[0]), argument(arguments[1]))
                else {
                    return None;
                };
                let mut changes = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
                if name == "addFeature" {
                    changes.0.push((biome, step, id));
                    Some(0)
                } else {
                    changes.1.push((biome, step, id));
                    // shortcut: says it removed the feature without checking that the biome had
                    // it; a mod that reads the answer needs the biome's placed features here.
                    Some(1)
                }
            })()
        }
        _ => return None,
    };
    Some(answer)
}

/// A biome's placed features by step, as their ids: vanilla's, with what the modifications so
/// far add and remove, as Fabric's live generation settings.
fn current_features(biome: u8) -> Option<Vec<Vec<String>>> {
    let found = pumpkin_data::biome_registry::by_id(biome)?;
    let name = |feature: &pumpkin_data::placed_feature::PlacedFeature| {
        let name = feature.to_name();
        if name.contains(':') { name.to_owned() } else { format!("minecraft:{name}") }
    };
    let mut steps: Vec<Vec<String>> = pumpkin_data::biome_registry::features(found)
        .iter()
        .map(|step| step.iter().map(name).collect())
        .collect();
    let changes = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    for (at, step, id) in &changes.0 {
        if *at == biome {
            if steps.len() <= *step {
                steps.resize(step + 1, Vec::new());
            }
            steps[*step].push(id.clone());
        }
    }
    for (at, step, id) in &changes.1 {
        if *at == biome && let Some(list) = steps.get_mut(*step) {
            list.retain(|kept| kept != id);
        }
    }
    Some(steps)
}

fn selector(selector: Selector) -> i64 {
    constant(Object::BiomeSelector(selector), |known| {
        matches!(known, Object::BiomeSelector(other) if *other == selector)
    })
}

/// Runs the code mods' modifications over every biome of the vanilla dimensions: what they
/// add and remove, as (biome, step, placed feature id).
#[allow(clippy::type_complexity)]
pub(super) fn run() -> Option<(Vec<(u8, usize, String)>, Vec<(u8, usize, String)>)> {
    let mut modifications = MODIFICATIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if modifications.is_empty() {
        return Some(Default::default());
    }
    let module = MODULE.get()?;
    modifications.sort_by(|a, b| a.0.cmp(&b.0));
    let mut biomes: Vec<(u8, &'static str)> = Vec::new();
    for dimension in ["overworld", "the_nether", "the_end"] {
        for biome in pumpkin_world::generation::vanilla_dimension_biomes(dimension)? {
            if !biomes.iter().any(|(id, _)| *id == biome.id) {
                biomes.push((biome.id, dimension));
            }
        }
    }
    for phase in 0..PHASES.len() {
        for (id, entries) in &modifications {
            for entry in entries.iter().filter(|entry| entry.phase == phase) {
                for &(biome, dimension) in &biomes {
                    let picked = match entry.picks {
                        Picks::Server(Selector::All) => true,
                        Picks::Server(Selector::Dimension(wanted)) => wanted == dimension,
                        Picks::Mod(predicate) => {
                            let words = [add(Object::BiomeSelection(biome))];
                            matches!(module.in_permanent_arena(|| module.run_lambda(predicate, &words)),
                                Ok(Some(Ok((0, picked)))) if picked != 0)
                        }
                    };
                    if !picked {
                        continue;
                    }
                    match &entry.action {
                        Action::Callback(modifier) => {
                            let words = [
                                add(Object::BiomeSelection(biome)),
                                add(Object::BiomeModificationContext(biome)),
                            ];
                            let ran = module.in_permanent_arena(|| module.run_lambda(*modifier, &words));
                            if !matches!(ran, Ok(Some(Ok((0, _))))) {
                                let status = match &ran {
                                    Ok(Some(Ok((status, _)))) => format!("estado {status}"),
                                    Ok(None) => "sin lambda compilada".to_owned(),
                                    _ => "error".to_owned(),
                                };
                                super::warn(&format!("modificación de biomas {id}: el modificador falló ({status})"));
                                return None;
                            }
                        }
                        Action::AddFeature(step, feature_id) => {
                            CHANGES
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .0
                                .push((biome, *step, feature_id.clone()));
                        }
                    }
                }
            }
        }
    }
    Some(std::mem::take(
        &mut *CHANGES.lock().unwrap_or_else(PoisonError::into_inner),
    ))
}
