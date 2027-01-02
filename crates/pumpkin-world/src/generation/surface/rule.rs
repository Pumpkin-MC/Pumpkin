use pumpkin_data::{
    BlockState,
    chunk::Biome,
    material_rule::{
        ConditionMaterialRule, MaterialCondition, MaterialRule, NoiseThresholdMaterialCondition,
        OreVeinMaterialRule, SequenceMaterialRule, StoneDepthMaterialCondition,
        VerticalGradientMaterialCondition, WaterMaterialCondition,
    },
};

use super::{
    HoleMaterialCondition, MaterialRuleContext, SurfaceMaterialCondition, steep_material_condition,
    test_condition, test_noise_threshold, test_stone_depth, test_vertical_gradient,
    test_water_material,
};
use crate::{
    ProtoChunk, chunk_system::generation_cache::SurfaceBiomeNeighborhood,
    generation::noise::router::surface_height_sampler::SurfaceHeightEstimateSampler,
};

enum CompiledCondResult {
    Const(bool),
    Dynamic(CompiledCondition),
}

enum CompiledCondition {
    Biome(&'static [&'static Biome]),
    NoiseThreshold(&'static NoiseThresholdMaterialCondition),
    VerticalGradient {
        true_at: i32,
        false_at: i32,
        cond: &'static VerticalGradientMaterialCondition,
    },
    YAbove {
        anchor_y: i32,
        add_stone_depth: bool,
        surface_depth_multiplier: i32,
    },
    Water(&'static WaterMaterialCondition),
    Temperature,
    Steep,
    Not(Box<Self>),
    Hole,
    AbovePreliminarySurface,
    StoneDepth(&'static StoneDepthMaterialCondition),
}

impl CompiledCondition {
    fn compile(
        cond: &'static MaterialCondition,
        surface_biomes: &SurfaceBiomeNeighborhood,
        min_y: i16,
        height: u16,
    ) -> CompiledCondResult {
        match cond {
            MaterialCondition::Biome(biome) => {
                if !biome
                    .biome_is
                    .iter()
                    .any(|b| surface_biomes.contains_biome(b.id))
                {
                    return CompiledCondResult::Const(false);
                }
                if surface_biomes.single_biome().is_some() {
                    return CompiledCondResult::Const(true);
                }
                CompiledCondResult::Dynamic(Self::Biome(biome.biome_is))
            }
            MaterialCondition::Not(not) => {
                match Self::compile(not.invert, surface_biomes, min_y, height) {
                    CompiledCondResult::Const(v) => CompiledCondResult::Const(!v),
                    CompiledCondResult::Dynamic(inner) => {
                        CompiledCondResult::Dynamic(Self::Not(Box::new(inner)))
                    }
                }
            }
            MaterialCondition::NoiseThreshold(nt) => {
                CompiledCondResult::Dynamic(Self::NoiseThreshold(nt))
            }
            MaterialCondition::VerticalGradient(vg) => {
                let true_at = vg.true_at_and_below.get_y(min_y, height);
                let false_at = vg.false_at_and_above.get_y(min_y, height);
                CompiledCondResult::Dynamic(Self::VerticalGradient {
                    true_at,
                    false_at,
                    cond: vg,
                })
            }
            MaterialCondition::YAbove(ay) => CompiledCondResult::Dynamic(Self::YAbove {
                anchor_y: ay.anchor.get_y(min_y, height),
                add_stone_depth: ay.add_stone_depth,
                surface_depth_multiplier: ay.surface_depth_multiplier,
            }),
            MaterialCondition::Water(w) => CompiledCondResult::Dynamic(Self::Water(w)),
            MaterialCondition::Temperature => CompiledCondResult::Dynamic(Self::Temperature),
            MaterialCondition::Steep => CompiledCondResult::Dynamic(Self::Steep),
            MaterialCondition::Hole(_) => CompiledCondResult::Dynamic(Self::Hole),
            MaterialCondition::AbovePreliminarySurface(_) => {
                CompiledCondResult::Dynamic(Self::AbovePreliminarySurface)
            }
            MaterialCondition::StoneDepth(sd) => CompiledCondResult::Dynamic(Self::StoneDepth(sd)),
        }
    }

    fn test(
        &self,
        chunk: &ProtoChunk,
        context: &mut MaterialRuleContext,
        surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
    ) -> bool {
        match self {
            Self::Biome(biome_is) => {
                let current_id = context.get_biome(chunk).id;
                biome_is.iter().any(|b| b.id == current_id)
            }
            Self::NoiseThreshold(nt) => test_noise_threshold(nt, context),
            Self::VerticalGradient {
                true_at,
                false_at,
                cond,
            } => {
                let block_y = context.block_pos_y;
                if block_y <= *true_at {
                    return true;
                }
                if block_y >= *false_at {
                    return false;
                }
                test_vertical_gradient(cond, context)
            }
            Self::YAbove {
                anchor_y,
                add_stone_depth,
                surface_depth_multiplier,
            } => {
                context.block_pos_y
                    + if *add_stone_depth {
                        context.stone_depth_above
                    } else {
                        0
                    }
                    >= *anchor_y + context.run_depth * *surface_depth_multiplier
            }
            Self::Water(w) => test_water_material(w, context),
            Self::Temperature => {
                let biome = context.get_biome(chunk);
                biome.weather.compute_temperature(
                    context.block_pos_x as f64,
                    context.block_pos_y,
                    context.block_pos_z as f64,
                    context.sea_level,
                ) < 0.15f32
            }
            Self::Steep => *context.steep_material_condition.get_or_insert_with(|| {
                steep_material_condition(chunk, context.block_pos_x, context.block_pos_z)
            }),
            Self::Not(inner) => !inner.test(chunk, context, surface_height_estimate_sampler),
            Self::Hole => HoleMaterialCondition::test(context),
            Self::AbovePreliminarySurface => {
                SurfaceMaterialCondition::test(context, surface_height_estimate_sampler)
            }
            Self::StoneDepth(sd) => test_stone_depth(sd, context),
        }
    }
}

/// Chunk-specialized surface rule with dead biome branches pruned once per chunk.
pub struct CompiledMaterialRule(CompiledRuleKind);

enum CompiledRuleKind {
    Badlands,
    Block(&'static BlockState),
    Sequence(Vec<Self>),
    Condition(CompiledCondition, Box<Self>),
    OreVein(&'static OreVeinMaterialRule),
}

impl CompiledMaterialRule {
    pub(crate) fn compile(
        rule: &'static MaterialRule,
        surface_biomes: &SurfaceBiomeNeighborhood,
        min_y: i16,
        height: u16,
    ) -> Option<Self> {
        CompiledRuleKind::compile(rule, surface_biomes, min_y, height).map(Self)
    }

    pub(crate) fn try_apply(
        &self,
        chunk: &ProtoChunk,
        context: &mut MaterialRuleContext,
        surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
    ) -> Option<&'static BlockState> {
        self.0
            .try_apply(chunk, context, surface_height_estimate_sampler)
    }
}

impl CompiledRuleKind {
    fn compile(
        rule: &'static MaterialRule,
        surface_biomes: &SurfaceBiomeNeighborhood,
        min_y: i16,
        height: u16,
    ) -> Option<Self> {
        match rule {
            MaterialRule::Badlands(_) => Some(Self::Badlands),
            MaterialRule::Block(b) => Some(Self::Block(b.result_state)),
            MaterialRule::OreVein(ov) => Some(Self::OreVein(ov)),
            MaterialRule::Condition(c) => {
                match CompiledCondition::compile(&c.if_true, surface_biomes, min_y, height) {
                    CompiledCondResult::Const(false) => None,
                    CompiledCondResult::Const(true) => {
                        Self::compile(c.then_run, surface_biomes, min_y, height)
                    }
                    CompiledCondResult::Dynamic(cond) => {
                        let then_run = Self::compile(c.then_run, surface_biomes, min_y, height)?;
                        Some(Self::Condition(cond, Box::new(then_run)))
                    }
                }
            }
            MaterialRule::Sequence(seq) => {
                let mut out = Vec::with_capacity(seq.sequence.len());
                for child in seq.sequence {
                    let Some(compiled) = Self::compile(child, surface_biomes, min_y, height) else {
                        continue;
                    };
                    match compiled {
                        Self::Sequence(nested) => out.extend(nested),
                        other => out.push(other),
                    }
                    if matches!(out.last(), Some(Self::Block(_) | Self::Badlands)) {
                        break;
                    }
                }
                match out.len() {
                    0 => None,
                    1 => out.pop(),
                    _ => Some(Self::Sequence(out)),
                }
            }
        }
    }

    fn try_apply(
        &self,
        chunk: &ProtoChunk,
        context: &mut MaterialRuleContext,
        surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
    ) -> Option<&'static BlockState> {
        match self {
            Self::Badlands => Some(BadLandsMaterialRule::try_apply(context)),
            Self::Block(state) => Some(state),
            Self::OreVein(ov) => context.try_apply_ore_vein(ov),
            Self::Sequence(seq) => {
                for rule in seq {
                    if let Some(state) =
                        rule.try_apply(chunk, context, surface_height_estimate_sampler)
                    {
                        return Some(state);
                    }
                }
                None
            }
            Self::Condition(cond, then_run) => {
                if cond.test(chunk, context, surface_height_estimate_sampler) {
                    then_run.try_apply(chunk, context, surface_height_estimate_sampler)
                } else {
                    None
                }
            }
        }
    }
}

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
