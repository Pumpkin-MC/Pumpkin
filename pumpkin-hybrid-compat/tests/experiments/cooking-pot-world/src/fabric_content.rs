//! Blocks, items and biome features a Fabric initializer registers, as the compatibility
//! workspace evaluates them from the JAR's bytecode.

use crate::placed_features::InstalledFeatures;
use pumpkin_core::block::BlockBehaviour;
use pumpkin_data::BlockId;
use pumpkin_data::{
    Block,
    block_properties::{EnumVariants, NoteblockInstrument},
    block_registry::{BlockDrops, BlockExtras, BlockRegistration, PropertyDefinition, PropertyKind, ShapeDefinition},
    item::Item,
    item_registry::ItemRegistration,
};
use pumpkin_hybrid_compat::{Result, aot::fabric_content::FabricContent};
use pumpkin_util::math::{
    experience::Experience,
    int_provider::{IntProvider, NormalIntProvider, UniformIntProvider},
};
use std::{path::PathBuf, sync::Arc};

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

fn instrument(field: &str) -> Option<NoteblockInstrument> {
    (0..NoteblockInstrument::variant_count())
        .map(NoteblockInstrument::from_index)
        .find(|instrument| instrument.to_value().eq_ignore_ascii_case(field))
}

/// Registers the blocks, then the items, of every JAR in order, and returns the behaviour of
/// the blocks whose class the general module compiled.
pub(super) fn register(
    jars: &[(PathBuf, FabricContent)],
) -> Result<Vec<(BlockId, Arc<dyn BlockBehaviour>)>> {
    let mut behaviours: Vec<(BlockId, Arc<dyn BlockBehaviour>)> = Vec::new();
    for (jar, content) in jars {
        let mut module = None;
        let fail = |error: String| format!("{}: {error}", jar.display());
        // The console's item and block names: vanilla keys resolve under `minecraft:`.
        for (key, text) in pumpkin_hybrid_compat::jar_reader::en_us_translations(jar)? {
            pumpkin_util::translation::add_translation(
                "minecraft".to_owned(),
                key,
                text,
                pumpkin_util::translation::Locale::EnUs,
            );
        }
        for block in &content.blocks {
            let registered = register_block(block).map_err(fail)?;
            if let Some(class) = &block.class {
                if module.is_none() {
                    module = Some(crate::world_host::load(jar)?);
                }
                let module = module.clone().expect("módulo cargado");
                behaviours.push((
                    registered.id,
                    Arc::new(crate::world_host::CompiledBlock {
                        module,
                        class: class.replace('.', "/"),
                        block: registered,
                    }),
                ));
            }
        }
        for item in &content.items {
            let registered = Item::register_dynamic(ItemRegistration {
                key: item.key.clone(),
                components: block_name(item),
                max_stack_size: Some(item.max_stack_size),
            })
            .map_err(|error| fail(format!("objeto {}: {error:?}", item.key)))?;
            if let Some(block) = &item.block {
                Block::link_dynamic_item(block, registered.id)
                    .map_err(|error| fail(format!("objeto {}: {error:?}", item.key)))?;
            }
        }
        if !content.blocks.is_empty() || !content.items.is_empty() {
            println!(
                "Contenido Fabric: {} bloques y {} objetos de {}",
                content.blocks.len(),
                content.items.len(),
                jar.display()
            );
        }
    }
    Ok(behaviours)
}

/// Registers one block with Pumpkin, as a Fabric initializer's `Registry.register` does.
pub(super) fn register_block(
    block: &pumpkin_hybrid_compat::aot::fabric_content::ContentBlock,
) -> std::result::Result<&'static Block, String> {
    let (namespace, path) = block
        .key
        .split_once(':')
        .ok_or_else(|| "clave".to_owned())?;
    let extras = BlockExtras {
        speed_factor: Some(block.speed_factor),
        jump_factor: Some(block.jump_factor),
        instrument: Some(instrument(&block.instrument).ok_or_else(|| {
            format!("instrumento {} desconocido", block.instrument)
        })?),
        experience: block
            .experience
            .map(|(min_inclusive, max_inclusive)| Experience {
                experience: IntProvider::Object(NormalIntProvider::Uniform(
                    UniformIntProvider {
                        min_inclusive,
                        max_inclusive,
                    },
                )),
            }),
    };
    Block::register_dynamic_with(
        BlockRegistration {
            key: block.key.clone(),
            properties: block
                .properties
                .iter()
                .map(|(name, values)| PropertyDefinition {
                    name: name.clone(),
                    kind: if values == &["true", "false"] {
                        PropertyKind::Bool
                    } else {
                        PropertyKind::Enum(values.clone())
                    },
                })
                .collect(),
            default_state: block.default_state.clone(),
            hardness: block.hardness,
            blast_resistance: block.blast_resistance,
            requires_correct_tool: block.requires_correct_tool,
            sound_type: block.sound_type.to_ascii_lowercase(),
            luminance: block.luminance,
            can_occlude: block.can_occlude,
            replaceable: block.replaceable,
            map_color: block.map_color,
            collision_shape: if block.has_collision { ShapeDefinition::FullCube } else { ShapeDefinition::Empty },
            selection_shape: ShapeDefinition::FullCube,
            connect_rules: Vec::new(),
            // Vanilla's default loot table of a block, filled by the JAR's data.
            drops: BlockDrops::LootTable(format!("{namespace}:blocks/{path}")),
            // The JAR's block tags name it.
            tags: Vec::new(),
        },
        extras,
    )
    .map_err(|error| format!("bloque {}: {error:?}", block.key))
}

/// A `useBlockDescriptionPrefix` item's name, `block.<ns>.<path>` (vanilla `Block.getDescriptionId`).
fn block_name(
    item: &pumpkin_hybrid_compat::aot::fabric_content::ContentItem,
) -> Vec<(
    pumpkin_data::data_component::DataComponent,
    Box<dyn pumpkin_data::data_component_impl::DataComponentImpl>,
)> {
    use pumpkin_data::data_component_impl::DataComponentImpl as _;
    let Some(block) = item.block.as_ref().filter(|_| item.block_name) else {
        return Vec::new();
    };
    let (namespace, path) = block.split_once(':').unwrap_or(("minecraft", block));
    vec![(
        pumpkin_data::data_component::DataComponent::ItemName,
        pumpkin_data::data_component_impl::ItemNameImpl {
            name: std::borrow::Cow::Owned(format!("block.{namespace}.{}", path.replace('/', "."))),
            component: None,
        }
        .to_dyn(),
    )]
}

/// Adds the placed features of `BiomeModifications.addFeature` to the biomes of their
/// dimension, once the biomes are installed.
pub(super) fn add_features(
    jars: &[(PathBuf, FabricContent)],
    placed: &InstalledFeatures,
    mut additions: Vec<(u8, usize, pumpkin_data::placed_feature::PlacedFeature)>,
    removals: Vec<(u8, usize, pumpkin_data::placed_feature::PlacedFeature)>,
) -> Result<()> {
    for (jar, content) in jars {
        for addition in &content.features {
            let fail = |what: &str| format!("{}: {} {what}", jar.display(), addition.feature);
            let step = STEPS
                .iter()
                .position(|step| *step == addition.step)
                .ok_or_else(|| fail("paso de generación desconocido"))?;
            let (feature, _) = placed
                .biome_placements
                .get(&addition.feature)
                .ok_or_else(|| fail("placed_feature ausente"))?;
            // shortcut: the vanilla biome source of each dimension, not one a JAR replaces.
            let biomes = pumpkin_world::generation::vanilla_dimension_biomes(&addition.dimension)
                .ok_or_else(|| fail("dimensión fuera del contrato"))?;
            additions.extend(biomes.iter().map(|biome| (biome.id, step, *feature)));
        }
    }
    if additions.is_empty() && removals.is_empty() {
        return Ok(());
    }
    let count = additions.len();
    pumpkin_data::biome_registry::install_feature_modifications(additions, removals)?;
    pumpkin_world::generation::validate_feature_order()?;
    println!("Contenido Fabric: {count} features añadidas a biomas");
    Ok(())
}
