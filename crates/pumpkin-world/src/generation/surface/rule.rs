use pumpkin_data::{
    BlockState,
    material_rule::{ConditionMaterialRule, MaterialCondition, MaterialRule, SequenceMaterialRule},
};

use super::MaterialRuleContext;
use crate::{
    ProtoChunk,
    chunk_system::generation_cache::SurfaceBiomeNeighborhood,
    generation::{
        noise::router::surface_height_sampler::SurfaceHeightEstimateSampler,
        surface::test_condition,
    },
};

pub fn try_apply_material_rule(
    rule: &MaterialRule,
    chunk: &mut ProtoChunk,
    context: &mut MaterialRuleContext,
    surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
) -> Option<&'static BlockState> {
    match rule {
        MaterialRule::Badlands(_badlands) => Some(BadLandsMaterialRule::try_apply(context)),
        MaterialRule::Block(block) => Some(BlockMaterialRule::try_apply(block.result_state)),
        MaterialRule::Sequence(sequence) => {
            try_apply_sequence(sequence, chunk, context, surface_height_estimate_sampler)
        }
        MaterialRule::Condition(condition) => {
            try_apply_condition(condition, chunk, context, surface_height_estimate_sampler)
        }
        MaterialRule::OreVein(ore_vein) => context.try_apply_ore_vein(ore_vein),
    }
}

pub struct BadLandsMaterialRule;

impl BadLandsMaterialRule {
    pub fn try_apply(context: &mut MaterialRuleContext) -> &'static BlockState {
        context.terrain_builder.get_terracotta_block(
            context.block_pos_x,
            context.block_pos_y,
            context.block_pos_z,
        )
    }
}

pub struct BlockMaterialRule;

impl BlockMaterialRule {
    pub const fn try_apply(state: &'static BlockState) -> &'static BlockState {
        state
    }
}

pub fn try_apply_sequence(
    rule: &SequenceMaterialRule,
    chunk: &mut ProtoChunk,
    context: &mut MaterialRuleContext,
    surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
) -> Option<&'static BlockState> {
    for seq in rule.sequence {
        if let Some(state) =
            try_apply_material_rule(seq, chunk, context, surface_height_estimate_sampler)
        {
            return Some(state);
        }
    }
    None
}

pub fn try_apply_condition(
    rule: &ConditionMaterialRule,
    chunk: &mut ProtoChunk,
    context: &mut MaterialRuleContext,
    surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
) -> Option<&'static BlockState> {
    if test_condition(
        &rule.if_true,
        chunk,
        context,
        surface_height_estimate_sampler,
    ) {
        return try_apply_material_rule(
            rule.then_run,
            chunk,
            context,
            surface_height_estimate_sampler,
        );
    }
    None
}

/// A surface rule without the branches that no biome around the chunk can reach.
pub enum PrunedRule {
    Leaf(&'static MaterialRule),
    Sequence(Vec<Self>),
    Condition(&'static MaterialCondition, Box<Self>),
}

impl PrunedRule {
    /// Returns `None` when the rule can never place a block in this chunk.
    pub(crate) fn new(
        rule: &'static MaterialRule,
        biomes: &SurfaceBiomeNeighborhood,
    ) -> Option<Self> {
        match rule {
            MaterialRule::Sequence(sequence) => {
                let rules: Vec<_> = sequence
                    .sequence
                    .iter()
                    .filter_map(|rule| Self::new(rule, biomes))
                    .collect();
                (!rules.is_empty()).then_some(Self::Sequence(rules))
            }
            MaterialRule::Condition(condition) => {
                let known = known_result(&condition.if_true, biomes);
                if known == Some(false) {
                    return None;
                }
                let then_run = Self::new(condition.then_run, biomes)?;
                Some(if known == Some(true) {
                    then_run
                } else {
                    Self::Condition(&condition.if_true, Box::new(then_run))
                })
            }
            MaterialRule::Badlands(_) | MaterialRule::Block(_) | MaterialRule::OreVein(_) => {
                Some(Self::Leaf(rule))
            }
        }
    }

    pub(crate) fn try_apply(
        &self,
        chunk: &mut ProtoChunk,
        context: &mut MaterialRuleContext,
        surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
    ) -> Option<&'static BlockState> {
        match self {
            Self::Leaf(rule) => {
                try_apply_material_rule(rule, chunk, context, surface_height_estimate_sampler)
            }
            Self::Sequence(rules) => rules
                .iter()
                .find_map(|rule| rule.try_apply(chunk, context, surface_height_estimate_sampler)),
            Self::Condition(condition, then_run) => {
                if test_condition(condition, chunk, context, surface_height_estimate_sampler) {
                    then_run.try_apply(chunk, context, surface_height_estimate_sampler)
                } else {
                    None
                }
            }
        }
    }
}

/// The result of a condition that is the same for every block of the chunk.
fn known_result(condition: &MaterialCondition, biomes: &SurfaceBiomeNeighborhood) -> Option<bool> {
    match condition {
        MaterialCondition::Biome(condition) => {
            let reachable = condition
                .biome_is
                .iter()
                .any(|biome| biomes.contains_biome(biome.id));
            if !reachable {
                Some(false)
            } else if biomes.single_biome().is_some() {
                Some(true)
            } else {
                None
            }
        }
        MaterialCondition::Not(condition) => {
            known_result(condition.invert, biomes).map(|result| !result)
        }
        _ => None,
    }
}
