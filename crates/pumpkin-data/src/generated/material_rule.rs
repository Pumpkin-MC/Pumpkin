/* This file is generated. Do not edit manually. */
use crate::BlockState;
use crate::biome::Biome;
use crate::chunk::DoublePerlinNoiseParameters;
use crate::dimension::Dimension;
use pumpkin_util::y_offset::Absolute;
use pumpkin_util::y_offset::YOffset;
pub struct BlockMaterialRule {
    pub result_state: &'static BlockState,
}
pub struct SequenceMaterialRule {
    pub sequence: &'static [MaterialRule],
}
pub struct ConditionMaterialRule {
    pub if_true: MaterialCondition,
    pub then_run: &'static MaterialRule,
}
pub struct BadLandsMaterialRule;
pub struct OreVeinMaterialRule {
    pub ore_block: &'static BlockState,
    pub raw_ore_block: &'static BlockState,
    pub filler_block: &'static BlockState,
    pub raw_ore_chance: f32,
    pub min_y: i32,
    pub max_y: i32,
    pub is_iron: bool,
}
pub enum MaterialRule {
    Block(BlockMaterialRule),
    Sequence(SequenceMaterialRule),
    Condition(ConditionMaterialRule),
    Badlands(BadLandsMaterialRule),
    OreVein(OreVeinMaterialRule),
}
impl MaterialRule {
    #[must_use]
    pub fn from_name(name: &str) -> Option<&'static Self> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        match name {
            "overworld" | "amplified" | "large_biomes" => Some(&OVERWORLD),
            "nether" => Some(&NETHER),
            "end" => Some(&END),
            "bedrock_floor" => Some(&BEDROCK_FLOOR),
            "bedrock_roof" => Some(&BEDROCK_ROOF),
            "overworld_caves" => Some(&OVERWORLD_CAVES),
            "overworld_floating_islands" => Some(&OVERWORLD_FLOATING_ISLANDS),
            _ => None,
        }
    }
    #[must_use]
    pub fn from_dimension(dimension: &Dimension) -> &'static Self {
        if dimension == &Dimension::OVERWORLD {
            &OVERWORLD
        } else if dimension == &Dimension::THE_NETHER {
            &NETHER
        } else {
            &END
        }
    }
}
pub struct BiomeMaterialCondition {
    pub biome_is: &'static [&'static Biome],
}
pub struct NoiseThresholdMaterialCondition {
    pub noise: DoublePerlinNoiseParameters,
    pub min_threshold: f64,
    pub max_threshold: f64,
}
pub struct VerticalGradientMaterialCondition {
    pub random_lo: u64,
    pub random_hi: u64,
    pub true_at_and_below: YOffset,
    pub false_at_and_above: YOffset,
}
pub struct AboveYMaterialCondition {
    pub anchor: YOffset,
    pub surface_depth_multiplier: i32,
    pub add_stone_depth: bool,
}
pub struct WaterMaterialCondition {
    pub offset: i32,
    pub surface_depth_multiplier: i32,
    pub add_stone_depth: bool,
}
pub struct HoleMaterialCondition;
pub struct NotMaterialCondition {
    pub invert: &'static MaterialCondition,
}
pub struct SurfaceMaterialCondition;
pub struct StoneDepthMaterialCondition {
    pub offset: i32,
    pub add_surface_depth: bool,
    pub secondary_depth_range: i32,
    pub surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType,
}
pub enum MaterialCondition {
    Biome(BiomeMaterialCondition),
    NoiseThreshold(NoiseThresholdMaterialCondition),
    VerticalGradient(VerticalGradientMaterialCondition),
    YAbove(AboveYMaterialCondition),
    Water(WaterMaterialCondition),
    Temperature,
    Steep,
    Not(NotMaterialCondition),
    Hole(HoleMaterialCondition),
    AbovePreliminarySurface(SurfaceMaterialCondition),
    StoneDepth(StoneDepthMaterialCondition),
}
pub const BEDROCK_FLOOR: MaterialRule = MaterialRule::Condition(ConditionMaterialRule {
    if_true: MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
        random_lo: 13544455532117611141u64,
        random_hi: 14185350335435586452u64,
        true_at_and_below: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
            above_bottom: 0i8,
        }),
        false_at_and_above: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
            above_bottom: 5i8,
        }),
    }),
    then_run: &MaterialRule::Block(BlockMaterialRule {
        result_state: crate::Block::BEDROCK.default_state,
    }),
});
pub const BEDROCK_ROOF: MaterialRule = MaterialRule::Condition(ConditionMaterialRule {
    if_true: MaterialCondition::Not(NotMaterialCondition {
        invert: &MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
            random_lo: 10285458612719284684u64,
            random_hi: 14520959502364845764u64,
            true_at_and_below: YOffset::BelowTop(pumpkin_util::y_offset::BelowTop {
                below_top: 5i8,
            }),
            false_at_and_above: YOffset::BelowTop(pumpkin_util::y_offset::BelowTop {
                below_top: 0i8,
            }),
        }),
    }),
    then_run: &MaterialRule::Block(BlockMaterialRule {
        result_state: crate::Block::BEDROCK.default_state,
    }),
});
pub const END: MaterialRule = MaterialRule::Block(BlockMaterialRule {
    result_state: crate::Block::END_STONE.default_state,
});
pub const NETHER: MaterialRule = MaterialRule::Sequence(SequenceMaterialRule {
    sequence: &[
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                random_lo: 13544455532117611141u64,
                random_hi: 14185350335435586452u64,
                true_at_and_below: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
                    above_bottom: 0i8,
                }),
                false_at_and_above: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
                    above_bottom: 5i8,
                }),
            }),
            then_run: &MaterialRule::Block(BlockMaterialRule {
                result_state: crate::Block::BEDROCK.default_state,
            }),
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::Not(NotMaterialCondition {
                invert: &MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                    random_lo: 10285458612719284684u64,
                    random_hi: 14520959502364845764u64,
                    true_at_and_below: YOffset::BelowTop(pumpkin_util::y_offset::BelowTop {
                        below_top: 5i8,
                    }),
                    false_at_and_above: YOffset::BelowTop(pumpkin_util::y_offset::BelowTop {
                        below_top: 0i8,
                    }),
                }),
            }),
            then_run: &MaterialRule::Block(BlockMaterialRule {
                result_state: crate::Block::BEDROCK.default_state,
            }),
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                anchor: YOffset::BelowTop(pumpkin_util::y_offset::BelowTop { below_top: 5i8 }),
                surface_depth_multiplier: 0i32,
                add_stone_depth: false,
            }),
            then_run: &MaterialRule::Block(BlockMaterialRule {
                result_state: crate::Block::NETHERRACK.default_state,
            }),
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                biome_is: &[&crate::biome::Biome::BASALT_DELTAS],
            }),
            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                sequence: &[
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: true,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                        }),
                        then_run: &MaterialRule::Block(BlockMaterialRule {
                            result_state: crate::Block::BASALT.default_state,
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: true,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                        noise: DoublePerlinNoiseParameters::PATCH,
                                        min_threshold: -0.012f64,
                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                            anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                absolute: 30i16,
                                            }),
                                            surface_depth_multiplier: 0i32,
                                            add_stone_depth: true,
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                                invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 35i16,
                                                    }),
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: true,
                                                }),
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::GRAVEL.default_state,
                                            }),
                                        }),
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                        noise: DoublePerlinNoiseParameters::NETHER_STATE_SELECTOR,
                                        min_threshold: 0f64,
                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::BASALT.default_state,
                                    }),
                                }),
                                MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::BLACKSTONE.default_state,
                                }),
                            ],
                        }),
                    }),
                ],
            }),
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                biome_is: &[&crate::biome::Biome::SOUL_SAND_VALLEY],
            }),
            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                sequence: &[
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: true,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                        noise: DoublePerlinNoiseParameters::NETHER_STATE_SELECTOR,
                                        min_threshold: 0f64,
                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::SOUL_SAND.default_state,
                                    }),
                                }),
                                MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::SOUL_SOIL.default_state,
                                }),
                            ],
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: true,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                        noise: DoublePerlinNoiseParameters::PATCH,
                                        min_threshold: -0.012f64,
                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                            anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                absolute: 30i16,
                                            }),
                                            surface_depth_multiplier: 0i32,
                                            add_stone_depth: true,
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                                invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 35i16,
                                                    }),
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: true,
                                                }),
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::GRAVEL.default_state,
                                            }),
                                        }),
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                        noise: DoublePerlinNoiseParameters::NETHER_STATE_SELECTOR,
                                        min_threshold: 0f64,
                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::SOUL_SAND.default_state,
                                    }),
                                }),
                                MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::SOUL_SOIL.default_state,
                                }),
                            ],
                        }),
                    }),
                ],
            }),
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                offset: 0i32,
                add_surface_depth: false,
                secondary_depth_range: 0i32,
                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
            }),
            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                sequence: &[
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::Not(NotMaterialCondition {
                            invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                    absolute: 32i16,
                                }),
                                surface_depth_multiplier: 0i32,
                                add_stone_depth: false,
                            }),
                        }),
                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                            if_true: MaterialCondition::Hole(HoleMaterialCondition),
                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                result_state: crate::Block::LAVA.default_state,
                            }),
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                            biome_is: &[&crate::biome::Biome::WARPED_FOREST],
                        }),
                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                invert: &MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::NETHERRACK,
                                    min_threshold: 0.54f64,
                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                }),
                            }),
                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                        absolute: 31i16,
                                    }),
                                    surface_depth_multiplier: 0i32,
                                    add_stone_depth: false,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                noise: DoublePerlinNoiseParameters::NETHER_WART,
                                                min_threshold: 1.17f64,
                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WARPED_WART_BLOCK.default_state,
                                            }),
                                        }),
                                        MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::WARPED_NYLIUM.default_state,
                                        }),
                                    ],
                                }),
                            }),
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                            biome_is: &[&crate::biome::Biome::CRIMSON_FOREST],
                        }),
                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                invert: &MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::NETHERRACK,
                                    min_threshold: 0.54f64,
                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                }),
                            }),
                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                        absolute: 31i16,
                                    }),
                                    surface_depth_multiplier: 0i32,
                                    add_stone_depth: false,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                noise: DoublePerlinNoiseParameters::NETHER_WART,
                                                min_threshold: 1.17f64,
                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::NETHER_WART_BLOCK.default_state,
                                            }),
                                        }),
                                        MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::CRIMSON_NYLIUM.default_state,
                                        }),
                                    ],
                                }),
                            }),
                        }),
                    }),
                ],
            }),
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                biome_is: &[&crate::biome::Biome::NETHER_WASTES],
            }),
            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                sequence: &[
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: true,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                        }),
                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                noise: DoublePerlinNoiseParameters::SOUL_SAND_LAYER,
                                min_threshold: -0.012f64,
                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                            }),
                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                sequence: &[
                                    MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Not(NotMaterialCondition {
                                            invert: &MaterialCondition::Hole(HoleMaterialCondition),
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 30i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: true,
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Not(NotMaterialCondition {
                                                    invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                            absolute: 35i16,
                                                        }),
                                                        surface_depth_multiplier: 0i32,
                                                        add_stone_depth: true,
                                                    }),
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::SOUL_SAND.default_state,
                                                }),
                                            }),
                                        }),
                                    }),
                                    MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::NETHERRACK.default_state,
                                    }),
                                ],
                            }),
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: false,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                        }),
                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                    absolute: 31i16,
                                }),
                                surface_depth_multiplier: 0i32,
                                add_stone_depth: false,
                            }),
                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Not(NotMaterialCondition {
                                    invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 35i16,
                                        }),
                                        surface_depth_multiplier: 0i32,
                                        add_stone_depth: true,
                                    }),
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                        noise: DoublePerlinNoiseParameters::GRAVEL_LAYER,
                                        min_threshold: -0.012f64,
                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                    }),
                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 32i16,
                                                    }),
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::GRAVEL.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Not(NotMaterialCondition {
                                                    invert: &MaterialCondition::Hole(HoleMaterialCondition),
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::GRAVEL.default_state,
                                                }),
                                            }),
                                        ],
                                    }),
                                }),
                            }),
                        }),
                    }),
                ],
            }),
        }),
        MaterialRule::Block(BlockMaterialRule {
            result_state: crate::Block::NETHERRACK.default_state,
        }),
    ],
});
pub const OVERWORLD: MaterialRule = MaterialRule::Sequence(SequenceMaterialRule {
    sequence: &[
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                random_lo: 13544455532117611141u64,
                random_hi: 14185350335435586452u64,
                true_at_and_below: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
                    above_bottom: 0i8,
                }),
                false_at_and_above: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
                    above_bottom: 5i8,
                }),
            }),
            then_run: &MaterialRule::Block(BlockMaterialRule {
                result_state: crate::Block::BEDROCK.default_state,
            }),
        }),
        MaterialRule::OreVein(OreVeinMaterialRule {
            ore_block: crate::Block::COPPER_ORE.default_state,
            raw_ore_block: crate::Block::RAW_COPPER_BLOCK.default_state,
            filler_block: crate::Block::GRANITE.default_state,
            raw_ore_chance: 0.02f32,
            min_y: 0i32,
            max_y: 50i32,
            is_iron: false,
        }),
        MaterialRule::OreVein(OreVeinMaterialRule {
            ore_block: crate::Block::DEEPSLATE_IRON_ORE.default_state,
            raw_ore_block: crate::Block::RAW_IRON_BLOCK.default_state,
            filler_block: crate::Block::TUFF.default_state,
            raw_ore_chance: 0.02f32,
            min_y: -60i32,
            max_y: -8i32,
            is_iron: true,
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::AbovePreliminarySurface(SurfaceMaterialCondition),
            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                sequence: &[
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: false,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[&crate::biome::Biome::WOODED_BADLANDS],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                            anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                absolute: 97i16,
                                            }),
                                            surface_depth_multiplier: 2i32,
                                            add_stone_depth: false,
                                        }),
                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                        noise: DoublePerlinNoiseParameters::SURFACE,
                                                        min_threshold: -0.909f64,
                                                        max_threshold: -0.5454f64,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::COARSE_DIRT.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                        noise: DoublePerlinNoiseParameters::SURFACE,
                                                        min_threshold: -0.1818f64,
                                                        max_threshold: 0.1818f64,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::COARSE_DIRT.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                        noise: DoublePerlinNoiseParameters::SURFACE,
                                                        min_threshold: 0.5454f64,
                                                        max_threshold: 0.909f64,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::COARSE_DIRT.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::GRASS_BLOCK.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::DIRT.default_state,
                                                        }),
                                                    ],
                                                }),
                                            ],
                                        }),
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[&crate::biome::Biome::SWAMP],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                            anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                absolute: 62i16,
                                            }),
                                            surface_depth_multiplier: 0i32,
                                            add_stone_depth: false,
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                                invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 63i16,
                                                    }),
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE_SWAMP,
                                                    min_threshold: 0f64,
                                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::WATER.default_state,
                                                }),
                                            }),
                                        }),
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[&crate::biome::Biome::MANGROVE_SWAMP],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                            anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                absolute: 60i16,
                                            }),
                                            surface_depth_multiplier: 0i32,
                                            add_stone_depth: false,
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                                invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 63i16,
                                                    }),
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE_SWAMP,
                                                    min_threshold: 0f64,
                                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::WATER.default_state,
                                                }),
                                            }),
                                        }),
                                    }),
                                }),
                            ],
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                            biome_is: &[
                                &crate::biome::Biome::BADLANDS,
                                &crate::biome::Biome::ERODED_BADLANDS,
                                &crate::biome::Biome::WOODED_BADLANDS,
                            ],
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: false,
                                        secondary_depth_range: 0i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 256i16,
                                                    }),
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 74i16,
                                                    }),
                                                    surface_depth_multiplier: 1i32,
                                                    add_stone_depth: true,
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: -0.909f64,
                                                                max_threshold: -0.5454f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::TERRACOTTA.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: -0.1818f64,
                                                                max_threshold: 0.1818f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::TERRACOTTA.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.5454f64,
                                                                max_threshold: 0.909f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::TERRACOTTA.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Badlands(BadLandsMaterialRule),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                    offset: -1i32,
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                offset: 0i32,
                                                                add_surface_depth: false,
                                                                secondary_depth_range: 0i32,
                                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::RED_SANDSTONE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::RED_SAND.default_state,
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Not(NotMaterialCondition {
                                                    invert: &MaterialCondition::Hole(HoleMaterialCondition),
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                    offset: -6i32,
                                                    surface_depth_multiplier: -1i32,
                                                    add_stone_depth: true,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::WHITE_TERRACOTTA.default_state,
                                                }),
                                            }),
                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                            offset: 0i32,
                                                            add_surface_depth: false,
                                                            secondary_depth_range: 0i32,
                                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::GRAVEL.default_state,
                                                    }),
                                                ],
                                            }),
                                        ],
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 63i16,
                                        }),
                                        surface_depth_multiplier: -1i32,
                                        add_stone_depth: true,
                                    }),
                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                        absolute: 63i16,
                                                    }),
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Not(NotMaterialCondition {
                                                        invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                            anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                                absolute: 74i16,
                                                            }),
                                                            surface_depth_multiplier: 1i32,
                                                            add_stone_depth: true,
                                                        }),
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                                    }),
                                                }),
                                            }),
                                            MaterialRule::Badlands(BadLandsMaterialRule),
                                        ],
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: true,
                                        secondary_depth_range: 0i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                            offset: -6i32,
                                            surface_depth_multiplier: -1i32,
                                            add_stone_depth: true,
                                        }),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::WHITE_TERRACOTTA.default_state,
                                        }),
                                    }),
                                }),
                            ],
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: false,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                        }),
                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                offset: -1i32,
                                surface_depth_multiplier: 0i32,
                                add_stone_depth: false,
                            }),
                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                sequence: &[
                                    MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                            biome_is: &[
                                                &crate::biome::Biome::FROZEN_OCEAN,
                                                &crate::biome::Biome::DEEP_FROZEN_OCEAN,
                                            ],
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Hole(HoleMaterialCondition),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::AIR.default_state,
                                            }),
                                        }),
                                    }),
                                    MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::FROZEN_PEAKS,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Steep,
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::PACKED_ICE,
                                                                min_threshold: 0f64,
                                                                max_threshold: 0.2f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::ICE,
                                                                min_threshold: 0f64,
                                                                max_threshold: 0.025f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::ICE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SNOW_BLOCK.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::SNOWY_SLOPES,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Steep,
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                                min_threshold: 0.35f64,
                                                                max_threshold: 0.6f64,
                                                            }),
                                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                    offset: -1i32,
                                                                    surface_depth_multiplier: 0i32,
                                                                    add_stone_depth: false,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::POWDER_SNOW.default_state,
                                                                }),
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SNOW_BLOCK.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::JAGGED_PEAKS,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Steep,
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SNOW_BLOCK.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[&crate::biome::Biome::GROVE],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                                min_threshold: 0.35f64,
                                                                max_threshold: 0.6f64,
                                                            }),
                                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                    offset: -1i32,
                                                                    surface_depth_multiplier: 0i32,
                                                                    add_stone_depth: false,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::POWDER_SNOW.default_state,
                                                                }),
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SNOW_BLOCK.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::STONY_PEAKS,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                        noise: DoublePerlinNoiseParameters::CALCITE,
                                                                        min_threshold: -0.0125f64,
                                                                        max_threshold: 0.0125f64,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::CALCITE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::STONY_SHORE,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                        noise: DoublePerlinNoiseParameters::GRAVEL,
                                                                        min_threshold: -0.05f64,
                                                                        max_threshold: 0.05f64,
                                                                    }),
                                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                        sequence: &[
                                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                                    offset: 0i32,
                                                                                    add_surface_depth: false,
                                                                                    secondary_depth_range: 0i32,
                                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                                }),
                                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                    result_state: crate::Block::STONE.default_state,
                                                                                }),
                                                                            }),
                                                                            MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::GRAVEL.default_state,
                                                                            }),
                                                                        ],
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::WINDSWEPT_HILLS,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.12121212121212122f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::WARM_OCEAN,
                                                                &crate::biome::Biome::BEACH,
                                                                &crate::biome::Biome::SNOWY_BEACH,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::SANDSTONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SAND.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::DESERT,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::SANDSTONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SAND.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::DRIPSTONE_CAVES,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::SULFUR_CAVES,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                                min_threshold: -0.4000000059604645f64,
                                                                                max_threshold: -0.10000000149011612f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CINNABAR.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                                min_threshold: 0f64,
                                                                                max_threshold: 0.4000000059604645f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::SULFUR.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                                min_threshold: 0.4000000059604645f64,
                                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CINNABAR.default_state,
                                                                            }),
                                                                        }),
                                                                    ],
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::ICE_CAVES,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: -0.6000000238418579f64,
                                                                                max_threshold: -0.5f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CALCITE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: -0.5f64,
                                                                                max_threshold: 0.20000000298023224f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: 0.20000000298023224f64,
                                                                                max_threshold: 0.30000001192092896f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CALCITE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: 0.30000001192092896f64,
                                                                                max_threshold: 0.5f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: 0.5f64,
                                                                                max_threshold: 0.699999988079071f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CALCITE.default_state,
                                                                            }),
                                                                        }),
                                                                    ],
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::MANGROVE_SWAMP,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::MUD.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::WINDSWEPT_SAVANNA,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.21212121212121213f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: -0.06060606060606061f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::COARSE_DIRT.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::WINDSWEPT_GRAVELLY_HILLS,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.24242424242424243f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                            offset: 0i32,
                                                                            add_surface_depth: false,
                                                                            secondary_depth_range: 0i32,
                                                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::STONE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::GRAVEL.default_state,
                                                                    }),
                                                                ],
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.12121212121212122f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: -0.12121212121212122f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                            offset: -1i32,
                                                                            surface_depth_multiplier: 0i32,
                                                                            add_stone_depth: false,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::GRASS_BLOCK.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::DIRT.default_state,
                                                                    }),
                                                                ],
                                                            }),
                                                        }),
                                                        MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::STONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::GRAVEL.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::OLD_GROWTH_PINE_TAIGA,
                                                        &crate::biome::Biome::OLD_GROWTH_SPRUCE_TAIGA,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.21212121212121213f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::COARSE_DIRT.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: -0.11515151515151514f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::PODZOL.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[&crate::biome::Biome::ICE_SPIKES],
                                                }),
                                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                        offset: -1i32,
                                                        surface_depth_multiplier: 0i32,
                                                        add_stone_depth: false,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::SNOW_BLOCK.default_state,
                                                    }),
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::MUSHROOM_FIELDS,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::MYCELIUM.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::DAPPLED_FOREST,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                        noise: DoublePerlinNoiseParameters::SMALL_PATCH,
                                                        min_threshold: 1.2000000476837158f64,
                                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::COARSE_DIRT.default_state,
                                                    }),
                                                }),
                                            }),
                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::GRASS_BLOCK.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::DIRT.default_state,
                                                    }),
                                                ],
                                            }),
                                        ],
                                    }),
                                ],
                            }),
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                            offset: -6i32,
                            surface_depth_multiplier: -1i32,
                            add_stone_depth: true,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: false,
                                        secondary_depth_range: 0i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                            biome_is: &[
                                                &crate::biome::Biome::FROZEN_OCEAN,
                                                &crate::biome::Biome::DEEP_FROZEN_OCEAN,
                                            ],
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Hole(HoleMaterialCondition),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WATER.default_state,
                                            }),
                                        }),
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: true,
                                        secondary_depth_range: 0i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::FROZEN_PEAKS,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Steep,
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::PACKED_ICE,
                                                                min_threshold: -0.5f64,
                                                                max_threshold: 0.2f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::ICE,
                                                                min_threshold: -0.0625f64,
                                                                max_threshold: 0.025f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::ICE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SNOW_BLOCK.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::SNOWY_SLOPES,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Steep,
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                                min_threshold: 0.45f64,
                                                                max_threshold: 0.58f64,
                                                            }),
                                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                    offset: -1i32,
                                                                    surface_depth_multiplier: 0i32,
                                                                    add_stone_depth: false,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::POWDER_SNOW.default_state,
                                                                }),
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SNOW_BLOCK.default_state,
                                                            }),
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::JAGGED_PEAKS,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::STONE.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[&crate::biome::Biome::GROVE],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                                min_threshold: 0.45f64,
                                                                max_threshold: 0.58f64,
                                                            }),
                                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                    offset: -1i32,
                                                                    surface_depth_multiplier: 0i32,
                                                                    add_stone_depth: false,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::POWDER_SNOW.default_state,
                                                                }),
                                                            }),
                                                        }),
                                                        MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::DIRT.default_state,
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::STONY_PEAKS,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                        noise: DoublePerlinNoiseParameters::CALCITE,
                                                                        min_threshold: -0.0125f64,
                                                                        max_threshold: 0.0125f64,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::CALCITE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::STONY_SHORE,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                        noise: DoublePerlinNoiseParameters::GRAVEL,
                                                                        min_threshold: -0.05f64,
                                                                        max_threshold: 0.05f64,
                                                                    }),
                                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                        sequence: &[
                                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                                    offset: 0i32,
                                                                                    add_surface_depth: false,
                                                                                    secondary_depth_range: 0i32,
                                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                                }),
                                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                    result_state: crate::Block::STONE.default_state,
                                                                                }),
                                                                            }),
                                                                            MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::GRAVEL.default_state,
                                                                            }),
                                                                        ],
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::WINDSWEPT_HILLS,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.12121212121212122f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::WARM_OCEAN,
                                                                &crate::biome::Biome::BEACH,
                                                                &crate::biome::Biome::SNOWY_BEACH,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::SANDSTONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SAND.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::DESERT,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::SANDSTONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SAND.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::DRIPSTONE_CAVES,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::SULFUR_CAVES,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                                min_threshold: -0.4000000059604645f64,
                                                                                max_threshold: -0.10000000149011612f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CINNABAR.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                                min_threshold: 0f64,
                                                                                max_threshold: 0.4000000059604645f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::SULFUR.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                                min_threshold: 0.4000000059604645f64,
                                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CINNABAR.default_state,
                                                                            }),
                                                                        }),
                                                                    ],
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::ICE_CAVES,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: -0.6000000238418579f64,
                                                                                max_threshold: -0.5f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CALCITE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: -0.5f64,
                                                                                max_threshold: 0.20000000298023224f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: 0.20000000298023224f64,
                                                                                max_threshold: 0.30000001192092896f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CALCITE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: 0.30000001192092896f64,
                                                                                max_threshold: 0.5f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::PACKED_ICE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                                noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                                min_threshold: 0.5f64,
                                                                                max_threshold: 0.699999988079071f64,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::CALCITE.default_state,
                                                                            }),
                                                                        }),
                                                                    ],
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                            biome_is: &[
                                                                &crate::biome::Biome::MANGROVE_SWAMP,
                                                            ],
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::MUD.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::WINDSWEPT_SAVANNA,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                        noise: DoublePerlinNoiseParameters::SURFACE,
                                                        min_threshold: 0.21212121212121213f64,
                                                        max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::STONE.default_state,
                                                    }),
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                    biome_is: &[
                                                        &crate::biome::Biome::WINDSWEPT_GRAVELLY_HILLS,
                                                    ],
                                                }),
                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                    sequence: &[
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.24242424242424243f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                            offset: 0i32,
                                                                            add_surface_depth: false,
                                                                            secondary_depth_range: 0i32,
                                                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::STONE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::GRAVEL.default_state,
                                                                    }),
                                                                ],
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: 0.12121212121212122f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                noise: DoublePerlinNoiseParameters::SURFACE,
                                                                min_threshold: -0.12121212121212122f64,
                                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::DIRT.default_state,
                                                            }),
                                                        }),
                                                        MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::STONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::GRAVEL.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    ],
                                                }),
                                            }),
                                            MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::DIRT.default_state,
                                            }),
                                        ],
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[
                                            &crate::biome::Biome::WARM_OCEAN,
                                            &crate::biome::Biome::BEACH,
                                            &crate::biome::Biome::SNOWY_BEACH,
                                        ],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                            offset: 0i32,
                                            add_surface_depth: true,
                                            secondary_depth_range: 6i32,
                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                        }),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::SANDSTONE.default_state,
                                        }),
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[&crate::biome::Biome::DESERT],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                            offset: 0i32,
                                            add_surface_depth: true,
                                            secondary_depth_range: 30i32,
                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                        }),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::SANDSTONE.default_state,
                                        }),
                                    }),
                                }),
                            ],
                        }),
                    }),
                    MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                            offset: 0i32,
                            add_surface_depth: false,
                            secondary_depth_range: 0i32,
                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[
                                            &crate::biome::Biome::FROZEN_PEAKS,
                                            &crate::biome::Biome::JAGGED_PEAKS,
                                        ],
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::STONE.default_state,
                                    }),
                                }),
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[
                                            &crate::biome::Biome::WARM_OCEAN,
                                            &crate::biome::Biome::LUKEWARM_OCEAN,
                                            &crate::biome::Biome::DEEP_LUKEWARM_OCEAN,
                                        ],
                                    }),
                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                    offset: 0i32,
                                                    add_surface_depth: false,
                                                    secondary_depth_range: 0i32,
                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                }),
                                            }),
                                            MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::SAND.default_state,
                                            }),
                                        ],
                                    }),
                                }),
                                MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                offset: 0i32,
                                                add_surface_depth: false,
                                                secondary_depth_range: 0i32,
                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::STONE.default_state,
                                            }),
                                        }),
                                        MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::GRAVEL.default_state,
                                        }),
                                    ],
                                }),
                            ],
                        }),
                    }),
                ],
            }),
        }),
        MaterialRule::Sequence(SequenceMaterialRule {
            sequence: &[
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[&crate::biome::Biome::SULFUR_CAVES],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: -0.4000000059604645f64,
                                    max_threshold: -0.10000000149011612f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CINNABAR.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: 0f64,
                                    max_threshold: 0.4000000059604645f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::SULFUR.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: 0.4000000059604645f64,
                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CINNABAR.default_state,
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[&crate::biome::Biome::ICE_CAVES],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: -0.6000000238418579f64,
                                    max_threshold: -0.5f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: -0.5f64,
                                    max_threshold: 0.20000000298023224f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::PACKED_ICE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.20000000298023224f64,
                                    max_threshold: 0.30000001192092896f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.30000001192092896f64,
                                    max_threshold: 0.5f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::PACKED_ICE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.5f64,
                                    max_threshold: 0.699999988079071f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                        random_lo: 10411719568726253007u64,
                        random_hi: 14964796469053385315u64,
                        true_at_and_below: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                            absolute: 0i16,
                        }),
                        false_at_and_above: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                            absolute: 8i16,
                        }),
                    }),
                    then_run: &MaterialRule::Block(BlockMaterialRule {
                        result_state: crate::Block::DEEPSLATE.default_state,
                    }),
                }),
            ],
        }),
        MaterialRule::Block(BlockMaterialRule { result_state: crate::Block::STONE.default_state }),
    ],
});
pub const OVERWORLD_CAVES: MaterialRule = MaterialRule::Sequence(SequenceMaterialRule {
    sequence: &[
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::Not(NotMaterialCondition {
                invert: &MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                    random_lo: 10285458612719284684u64,
                    random_hi: 14520959502364845764u64,
                    true_at_and_below: YOffset::BelowTop(pumpkin_util::y_offset::BelowTop {
                        below_top: 5i8,
                    }),
                    false_at_and_above: YOffset::BelowTop(pumpkin_util::y_offset::BelowTop {
                        below_top: 0i8,
                    }),
                }),
            }),
            then_run: &MaterialRule::Block(BlockMaterialRule {
                result_state: crate::Block::BEDROCK.default_state,
            }),
        }),
        MaterialRule::Condition(ConditionMaterialRule {
            if_true: MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                random_lo: 13544455532117611141u64,
                random_hi: 14185350335435586452u64,
                true_at_and_below: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
                    above_bottom: 0i8,
                }),
                false_at_and_above: YOffset::AboveBottom(pumpkin_util::y_offset::AboveBottom {
                    above_bottom: 5i8,
                }),
            }),
            then_run: &MaterialRule::Block(BlockMaterialRule {
                result_state: crate::Block::BEDROCK.default_state,
            }),
        }),
        MaterialRule::OreVein(OreVeinMaterialRule {
            ore_block: crate::Block::COPPER_ORE.default_state,
            raw_ore_block: crate::Block::RAW_COPPER_BLOCK.default_state,
            filler_block: crate::Block::GRANITE.default_state,
            raw_ore_chance: 0.02f32,
            min_y: 0i32,
            max_y: 50i32,
            is_iron: false,
        }),
        MaterialRule::OreVein(OreVeinMaterialRule {
            ore_block: crate::Block::DEEPSLATE_IRON_ORE.default_state,
            raw_ore_block: crate::Block::RAW_IRON_BLOCK.default_state,
            filler_block: crate::Block::TUFF.default_state,
            raw_ore_chance: 0.02f32,
            min_y: -60i32,
            max_y: -8i32,
            is_iron: true,
        }),
        MaterialRule::Sequence(SequenceMaterialRule {
            sequence: &[
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                        offset: 0i32,
                        add_surface_depth: false,
                        secondary_depth_range: 0i32,
                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::WOODED_BADLANDS],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 97i16,
                                        }),
                                        surface_depth_multiplier: 2i32,
                                        add_stone_depth: false,
                                    }),
                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: -0.909f64,
                                                    max_threshold: -0.5454f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: -0.1818f64,
                                                    max_threshold: 0.1818f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: 0.5454f64,
                                                    max_threshold: 0.909f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::GRASS_BLOCK.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::DIRT.default_state,
                                                    }),
                                                ],
                                            }),
                                        ],
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::SWAMP],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 62i16,
                                        }),
                                        surface_depth_multiplier: 0i32,
                                        add_stone_depth: false,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Not(NotMaterialCondition {
                                            invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 63i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                noise: DoublePerlinNoiseParameters::SURFACE_SWAMP,
                                                min_threshold: 0f64,
                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WATER.default_state,
                                            }),
                                        }),
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::MANGROVE_SWAMP],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 60i16,
                                        }),
                                        surface_depth_multiplier: 0i32,
                                        add_stone_depth: false,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Not(NotMaterialCondition {
                                            invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 63i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                noise: DoublePerlinNoiseParameters::SURFACE_SWAMP,
                                                min_threshold: 0f64,
                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WATER.default_state,
                                            }),
                                        }),
                                    }),
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[
                            &crate::biome::Biome::BADLANDS,
                            &crate::biome::Biome::ERODED_BADLANDS,
                            &crate::biome::Biome::WOODED_BADLANDS,
                        ],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: false,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 256i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 74i16,
                                                }),
                                                surface_depth_multiplier: 1i32,
                                                add_stone_depth: true,
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.909f64,
                                                            max_threshold: -0.5454f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::TERRACOTTA.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.1818f64,
                                                            max_threshold: 0.1818f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::TERRACOTTA.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.5454f64,
                                                            max_threshold: 0.909f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::TERRACOTTA.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Badlands(BadLandsMaterialRule),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                offset: -1i32,
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                            offset: 0i32,
                                                            add_surface_depth: false,
                                                            secondary_depth_range: 0i32,
                                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::RED_SANDSTONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::RED_SAND.default_state,
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                                invert: &MaterialCondition::Hole(HoleMaterialCondition),
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                offset: -6i32,
                                                surface_depth_multiplier: -1i32,
                                                add_stone_depth: true,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WHITE_TERRACOTTA.default_state,
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                        offset: 0i32,
                                                        add_surface_depth: false,
                                                        secondary_depth_range: 0i32,
                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::STONE.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::GRAVEL.default_state,
                                                }),
                                            ],
                                        }),
                                    ],
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                        absolute: 63i16,
                                    }),
                                    surface_depth_multiplier: -1i32,
                                    add_stone_depth: true,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 63i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Not(NotMaterialCondition {
                                                    invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                            absolute: 74i16,
                                                        }),
                                                        surface_depth_multiplier: 1i32,
                                                        add_stone_depth: true,
                                                    }),
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Badlands(BadLandsMaterialRule),
                                    ],
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: true,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                                        offset: -6i32,
                                        surface_depth_multiplier: -1i32,
                                        add_stone_depth: true,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::WHITE_TERRACOTTA.default_state,
                                    }),
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                        offset: 0i32,
                        add_surface_depth: false,
                        secondary_depth_range: 0i32,
                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                    }),
                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                            offset: -1i32,
                            surface_depth_multiplier: 0i32,
                            add_stone_depth: false,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[
                                            &crate::biome::Biome::FROZEN_OCEAN,
                                            &crate::biome::Biome::DEEP_FROZEN_OCEAN,
                                        ],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Hole(HoleMaterialCondition),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::AIR.default_state,
                                        }),
                                    }),
                                }),
                                MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::FROZEN_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::PACKED_ICE,
                                                            min_threshold: 0f64,
                                                            max_threshold: 0.2f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::ICE,
                                                            min_threshold: 0f64,
                                                            max_threshold: 0.025f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::SNOWY_SLOPES],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.35f64,
                                                            max_threshold: 0.6f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::JAGGED_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::GROVE],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.35f64,
                                                            max_threshold: 0.6f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_PEAKS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::CALCITE,
                                                                    min_threshold: -0.0125f64,
                                                                    max_threshold: 0.0125f64,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::CALCITE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_SHORE,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::GRAVEL,
                                                                    min_threshold: -0.05f64,
                                                                    max_threshold: 0.05f64,
                                                                }),
                                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                                offset: 0i32,
                                                                                add_surface_depth: false,
                                                                                secondary_depth_range: 0i32,
                                                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::STONE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::GRAVEL.default_state,
                                                                        }),
                                                                    ],
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WINDSWEPT_HILLS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WARM_OCEAN,
                                                            &crate::biome::Biome::BEACH,
                                                            &crate::biome::Biome::SNOWY_BEACH,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[&crate::biome::Biome::DESERT],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::DRIPSTONE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::STONE.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::SULFUR_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: -0.4000000059604645f64,
                                                                            max_threshold: -0.10000000149011612f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0f64,
                                                                            max_threshold: 0.4000000059604645f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::SULFUR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0.4000000059604645f64,
                                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::ICE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.6000000238418579f64,
                                                                            max_threshold: -0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.5f64,
                                                                            max_threshold: 0.20000000298023224f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.20000000298023224f64,
                                                                            max_threshold: 0.30000001192092896f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.30000001192092896f64,
                                                                            max_threshold: 0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.5f64,
                                                                            max_threshold: 0.699999988079071f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::MANGROVE_SWAMP,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::MUD.default_state,
                                                    }),
                                                }),
                                            ],
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_SAVANNA,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.21212121212121213f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.06060606060606061f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::COARSE_DIRT.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_GRAVELLY_HILLS,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.24242424242424243f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::STONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::GRAVEL.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                        offset: -1i32,
                                                                        surface_depth_multiplier: 0i32,
                                                                        add_stone_depth: false,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::GRASS_BLOCK.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::DIRT.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::GRAVEL.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::OLD_GROWTH_PINE_TAIGA,
                                                    &crate::biome::Biome::OLD_GROWTH_SPRUCE_TAIGA,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.21212121212121213f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::COARSE_DIRT.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.11515151515151514f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PODZOL.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::ICE_SPIKES],
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                    offset: -1i32,
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::SNOW_BLOCK.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::MUSHROOM_FIELDS],
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::MYCELIUM.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::DAPPLED_FOREST],
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SMALL_PATCH,
                                                    min_threshold: 1.2000000476837158f64,
                                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                        offset: -1i32,
                                                        surface_depth_multiplier: 0i32,
                                                        add_stone_depth: false,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::GRASS_BLOCK.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::DIRT.default_state,
                                                }),
                                            ],
                                        }),
                                    ],
                                }),
                            ],
                        }),
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                        offset: -6i32,
                        surface_depth_multiplier: -1i32,
                        add_stone_depth: true,
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: false,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[
                                            &crate::biome::Biome::FROZEN_OCEAN,
                                            &crate::biome::Biome::DEEP_FROZEN_OCEAN,
                                        ],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Hole(HoleMaterialCondition),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::WATER.default_state,
                                        }),
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: true,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::FROZEN_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::PACKED_ICE,
                                                            min_threshold: -0.5f64,
                                                            max_threshold: 0.2f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::ICE,
                                                            min_threshold: -0.0625f64,
                                                            max_threshold: 0.025f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::SNOWY_SLOPES],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.45f64,
                                                            max_threshold: 0.58f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::JAGGED_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::STONE.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::GROVE],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.45f64,
                                                            max_threshold: 0.58f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::DIRT.default_state,
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_PEAKS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::CALCITE,
                                                                    min_threshold: -0.0125f64,
                                                                    max_threshold: 0.0125f64,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::CALCITE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_SHORE,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::GRAVEL,
                                                                    min_threshold: -0.05f64,
                                                                    max_threshold: 0.05f64,
                                                                }),
                                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                                offset: 0i32,
                                                                                add_surface_depth: false,
                                                                                secondary_depth_range: 0i32,
                                                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::STONE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::GRAVEL.default_state,
                                                                        }),
                                                                    ],
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WINDSWEPT_HILLS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WARM_OCEAN,
                                                            &crate::biome::Biome::BEACH,
                                                            &crate::biome::Biome::SNOWY_BEACH,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[&crate::biome::Biome::DESERT],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::DRIPSTONE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::STONE.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::SULFUR_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: -0.4000000059604645f64,
                                                                            max_threshold: -0.10000000149011612f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0f64,
                                                                            max_threshold: 0.4000000059604645f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::SULFUR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0.4000000059604645f64,
                                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::ICE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.6000000238418579f64,
                                                                            max_threshold: -0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.5f64,
                                                                            max_threshold: 0.20000000298023224f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.20000000298023224f64,
                                                                            max_threshold: 0.30000001192092896f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.30000001192092896f64,
                                                                            max_threshold: 0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.5f64,
                                                                            max_threshold: 0.699999988079071f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::MANGROVE_SWAMP,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::MUD.default_state,
                                                    }),
                                                }),
                                            ],
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_SAVANNA,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: 0.21212121212121213f64,
                                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::STONE.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_GRAVELLY_HILLS,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.24242424242424243f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::STONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::GRAVEL.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::DIRT.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::GRAVEL.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::DIRT.default_state,
                                        }),
                                    ],
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[
                                        &crate::biome::Biome::WARM_OCEAN,
                                        &crate::biome::Biome::BEACH,
                                        &crate::biome::Biome::SNOWY_BEACH,
                                    ],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: true,
                                        secondary_depth_range: 6i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::SANDSTONE.default_state,
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::DESERT],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: true,
                                        secondary_depth_range: 30i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::SANDSTONE.default_state,
                                    }),
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                        offset: 0i32,
                        add_surface_depth: false,
                        secondary_depth_range: 0i32,
                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[
                                        &crate::biome::Biome::FROZEN_PEAKS,
                                        &crate::biome::Biome::JAGGED_PEAKS,
                                    ],
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::STONE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[
                                        &crate::biome::Biome::WARM_OCEAN,
                                        &crate::biome::Biome::LUKEWARM_OCEAN,
                                        &crate::biome::Biome::DEEP_LUKEWARM_OCEAN,
                                    ],
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                offset: 0i32,
                                                add_surface_depth: false,
                                                secondary_depth_range: 0i32,
                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::SANDSTONE.default_state,
                                            }),
                                        }),
                                        MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::SAND.default_state,
                                        }),
                                    ],
                                }),
                            }),
                            MaterialRule::Sequence(SequenceMaterialRule {
                                sequence: &[
                                    MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                            offset: 0i32,
                                            add_surface_depth: false,
                                            secondary_depth_range: 0i32,
                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                        }),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::STONE.default_state,
                                        }),
                                    }),
                                    MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::GRAVEL.default_state,
                                    }),
                                ],
                            }),
                        ],
                    }),
                }),
            ],
        }),
        MaterialRule::Sequence(SequenceMaterialRule {
            sequence: &[
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[&crate::biome::Biome::SULFUR_CAVES],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: -0.4000000059604645f64,
                                    max_threshold: -0.10000000149011612f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CINNABAR.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: 0f64,
                                    max_threshold: 0.4000000059604645f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::SULFUR.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: 0.4000000059604645f64,
                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CINNABAR.default_state,
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[&crate::biome::Biome::ICE_CAVES],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: -0.6000000238418579f64,
                                    max_threshold: -0.5f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: -0.5f64,
                                    max_threshold: 0.20000000298023224f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::PACKED_ICE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.20000000298023224f64,
                                    max_threshold: 0.30000001192092896f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.30000001192092896f64,
                                    max_threshold: 0.5f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::PACKED_ICE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.5f64,
                                    max_threshold: 0.699999988079071f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                        random_lo: 10411719568726253007u64,
                        random_hi: 14964796469053385315u64,
                        true_at_and_below: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                            absolute: 0i16,
                        }),
                        false_at_and_above: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                            absolute: 8i16,
                        }),
                    }),
                    then_run: &MaterialRule::Block(BlockMaterialRule {
                        result_state: crate::Block::DEEPSLATE.default_state,
                    }),
                }),
            ],
        }),
        MaterialRule::Block(BlockMaterialRule { result_state: crate::Block::STONE.default_state }),
    ],
});
pub const OVERWORLD_FLOATING_ISLANDS: MaterialRule = MaterialRule::Sequence(SequenceMaterialRule {
    sequence: &[
        MaterialRule::OreVein(OreVeinMaterialRule {
            ore_block: crate::Block::COPPER_ORE.default_state,
            raw_ore_block: crate::Block::RAW_COPPER_BLOCK.default_state,
            filler_block: crate::Block::GRANITE.default_state,
            raw_ore_chance: 0.02f32,
            min_y: 0i32,
            max_y: 50i32,
            is_iron: false,
        }),
        MaterialRule::OreVein(OreVeinMaterialRule {
            ore_block: crate::Block::DEEPSLATE_IRON_ORE.default_state,
            raw_ore_block: crate::Block::RAW_IRON_BLOCK.default_state,
            filler_block: crate::Block::TUFF.default_state,
            raw_ore_chance: 0.02f32,
            min_y: -60i32,
            max_y: -8i32,
            is_iron: true,
        }),
        MaterialRule::Sequence(SequenceMaterialRule {
            sequence: &[
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                        offset: 0i32,
                        add_surface_depth: false,
                        secondary_depth_range: 0i32,
                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::WOODED_BADLANDS],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 97i16,
                                        }),
                                        surface_depth_multiplier: 2i32,
                                        add_stone_depth: false,
                                    }),
                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                        sequence: &[
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: -0.909f64,
                                                    max_threshold: -0.5454f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: -0.1818f64,
                                                    max_threshold: 0.1818f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                            MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: 0.5454f64,
                                                    max_threshold: 0.909f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::GRASS_BLOCK.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::DIRT.default_state,
                                                    }),
                                                ],
                                            }),
                                        ],
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::SWAMP],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 62i16,
                                        }),
                                        surface_depth_multiplier: 0i32,
                                        add_stone_depth: false,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Not(NotMaterialCondition {
                                            invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 63i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                noise: DoublePerlinNoiseParameters::SURFACE_SWAMP,
                                                min_threshold: 0f64,
                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WATER.default_state,
                                            }),
                                        }),
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::MANGROVE_SWAMP],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                            absolute: 60i16,
                                        }),
                                        surface_depth_multiplier: 0i32,
                                        add_stone_depth: false,
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Not(NotMaterialCondition {
                                            invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 63i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                        }),
                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                noise: DoublePerlinNoiseParameters::SURFACE_SWAMP,
                                                min_threshold: 0f64,
                                                max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WATER.default_state,
                                            }),
                                        }),
                                    }),
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[
                            &crate::biome::Biome::BADLANDS,
                            &crate::biome::Biome::ERODED_BADLANDS,
                            &crate::biome::Biome::WOODED_BADLANDS,
                        ],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: false,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 256i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 74i16,
                                                }),
                                                surface_depth_multiplier: 1i32,
                                                add_stone_depth: true,
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.909f64,
                                                            max_threshold: -0.5454f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::TERRACOTTA.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.1818f64,
                                                            max_threshold: 0.1818f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::TERRACOTTA.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.5454f64,
                                                            max_threshold: 0.909f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::TERRACOTTA.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Badlands(BadLandsMaterialRule),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                offset: -1i32,
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                            offset: 0i32,
                                                            add_surface_depth: false,
                                                            secondary_depth_range: 0i32,
                                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::RED_SANDSTONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::RED_SAND.default_state,
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Not(NotMaterialCondition {
                                                invert: &MaterialCondition::Hole(HoleMaterialCondition),
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                offset: -6i32,
                                                surface_depth_multiplier: -1i32,
                                                add_stone_depth: true,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::WHITE_TERRACOTTA.default_state,
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                        offset: 0i32,
                                                        add_surface_depth: false,
                                                        secondary_depth_range: 0i32,
                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::STONE.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::GRAVEL.default_state,
                                                }),
                                            ],
                                        }),
                                    ],
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                    anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                        absolute: 63i16,
                                    }),
                                    surface_depth_multiplier: -1i32,
                                    add_stone_depth: true,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::YAbove(AboveYMaterialCondition {
                                                anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                    absolute: 63i16,
                                                }),
                                                surface_depth_multiplier: 0i32,
                                                add_stone_depth: false,
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Not(NotMaterialCondition {
                                                    invert: &MaterialCondition::YAbove(AboveYMaterialCondition {
                                                        anchor: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                                                            absolute: 74i16,
                                                        }),
                                                        surface_depth_multiplier: 1i32,
                                                        add_stone_depth: true,
                                                    }),
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::ORANGE_TERRACOTTA.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Badlands(BadLandsMaterialRule),
                                    ],
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: true,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                                        offset: -6i32,
                                        surface_depth_multiplier: -1i32,
                                        add_stone_depth: true,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::WHITE_TERRACOTTA.default_state,
                                    }),
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                        offset: 0i32,
                        add_surface_depth: false,
                        secondary_depth_range: 0i32,
                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                    }),
                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                            offset: -1i32,
                            surface_depth_multiplier: 0i32,
                            add_stone_depth: false,
                        }),
                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                            sequence: &[
                                MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[
                                            &crate::biome::Biome::FROZEN_OCEAN,
                                            &crate::biome::Biome::DEEP_FROZEN_OCEAN,
                                        ],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Hole(HoleMaterialCondition),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::AIR.default_state,
                                        }),
                                    }),
                                }),
                                MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::FROZEN_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::PACKED_ICE,
                                                            min_threshold: 0f64,
                                                            max_threshold: 0.2f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::ICE,
                                                            min_threshold: 0f64,
                                                            max_threshold: 0.025f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::SNOWY_SLOPES],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.35f64,
                                                            max_threshold: 0.6f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::JAGGED_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::GROVE],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.35f64,
                                                            max_threshold: 0.6f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_PEAKS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::CALCITE,
                                                                    min_threshold: -0.0125f64,
                                                                    max_threshold: 0.0125f64,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::CALCITE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_SHORE,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::GRAVEL,
                                                                    min_threshold: -0.05f64,
                                                                    max_threshold: 0.05f64,
                                                                }),
                                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                                offset: 0i32,
                                                                                add_surface_depth: false,
                                                                                secondary_depth_range: 0i32,
                                                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::STONE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::GRAVEL.default_state,
                                                                        }),
                                                                    ],
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WINDSWEPT_HILLS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WARM_OCEAN,
                                                            &crate::biome::Biome::BEACH,
                                                            &crate::biome::Biome::SNOWY_BEACH,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[&crate::biome::Biome::DESERT],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::DRIPSTONE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::STONE.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::SULFUR_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: -0.4000000059604645f64,
                                                                            max_threshold: -0.10000000149011612f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0f64,
                                                                            max_threshold: 0.4000000059604645f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::SULFUR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0.4000000059604645f64,
                                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::ICE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.6000000238418579f64,
                                                                            max_threshold: -0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.5f64,
                                                                            max_threshold: 0.20000000298023224f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.20000000298023224f64,
                                                                            max_threshold: 0.30000001192092896f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.30000001192092896f64,
                                                                            max_threshold: 0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.5f64,
                                                                            max_threshold: 0.699999988079071f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::MANGROVE_SWAMP,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::MUD.default_state,
                                                    }),
                                                }),
                                            ],
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_SAVANNA,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.21212121212121213f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.06060606060606061f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::COARSE_DIRT.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_GRAVELLY_HILLS,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.24242424242424243f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::STONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::GRAVEL.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                        offset: -1i32,
                                                                        surface_depth_multiplier: 0i32,
                                                                        add_stone_depth: false,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::GRASS_BLOCK.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::DIRT.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::GRAVEL.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::OLD_GROWTH_PINE_TAIGA,
                                                    &crate::biome::Biome::OLD_GROWTH_SPRUCE_TAIGA,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.21212121212121213f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::COARSE_DIRT.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.11515151515151514f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PODZOL.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::ICE_SPIKES],
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                    offset: -1i32,
                                                    surface_depth_multiplier: 0i32,
                                                    add_stone_depth: false,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::SNOW_BLOCK.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::MUSHROOM_FIELDS],
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::MYCELIUM.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::DAPPLED_FOREST],
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SMALL_PATCH,
                                                    min_threshold: 1.2000000476837158f64,
                                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::COARSE_DIRT.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                        offset: -1i32,
                                                        surface_depth_multiplier: 0i32,
                                                        add_stone_depth: false,
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::GRASS_BLOCK.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::DIRT.default_state,
                                                }),
                                            ],
                                        }),
                                    ],
                                }),
                            ],
                        }),
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Water(WaterMaterialCondition {
                        offset: -6i32,
                        surface_depth_multiplier: -1i32,
                        add_stone_depth: true,
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: false,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                        biome_is: &[
                                            &crate::biome::Biome::FROZEN_OCEAN,
                                            &crate::biome::Biome::DEEP_FROZEN_OCEAN,
                                        ],
                                    }),
                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::Hole(HoleMaterialCondition),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::WATER.default_state,
                                        }),
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                    offset: 0i32,
                                    add_surface_depth: true,
                                    secondary_depth_range: 0i32,
                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::FROZEN_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::PACKED_ICE,
                                                            min_threshold: -0.5f64,
                                                            max_threshold: 0.2f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::ICE,
                                                            min_threshold: -0.0625f64,
                                                            max_threshold: 0.025f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::ICE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::SNOWY_SLOPES],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Steep,
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.45f64,
                                                            max_threshold: 0.58f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                            offset: -1i32,
                                                            surface_depth_multiplier: 0i32,
                                                            add_stone_depth: false,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::SNOW_BLOCK.default_state,
                                                        }),
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::JAGGED_PEAKS],
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::STONE.default_state,
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[&crate::biome::Biome::GROVE],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::POWDER_SNOW,
                                                            min_threshold: 0.45f64,
                                                            max_threshold: 0.58f64,
                                                        }),
                                                        then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                            if_true: MaterialCondition::Water(WaterMaterialCondition {
                                                                offset: -1i32,
                                                                surface_depth_multiplier: 0i32,
                                                                add_stone_depth: false,
                                                            }),
                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::POWDER_SNOW.default_state,
                                                            }),
                                                        }),
                                                    }),
                                                    MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::DIRT.default_state,
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Sequence(SequenceMaterialRule {
                                            sequence: &[
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_PEAKS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::CALCITE,
                                                                    min_threshold: -0.0125f64,
                                                                    max_threshold: 0.0125f64,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::CALCITE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::STONY_SHORE,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                    noise: DoublePerlinNoiseParameters::GRAVEL,
                                                                    min_threshold: -0.05f64,
                                                                    max_threshold: 0.05f64,
                                                                }),
                                                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                                    sequence: &[
                                                                        MaterialRule::Condition(ConditionMaterialRule {
                                                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                                offset: 0i32,
                                                                                add_surface_depth: false,
                                                                                secondary_depth_range: 0i32,
                                                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                            }),
                                                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                                result_state: crate::Block::STONE.default_state,
                                                                            }),
                                                                        }),
                                                                        MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::GRAVEL.default_state,
                                                                        }),
                                                                    ],
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WINDSWEPT_HILLS,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::WARM_OCEAN,
                                                            &crate::biome::Biome::BEACH,
                                                            &crate::biome::Biome::SNOWY_BEACH,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[&crate::biome::Biome::DESERT],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::SANDSTONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::SAND.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::DRIPSTONE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::STONE.default_state,
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::SULFUR_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: -0.4000000059604645f64,
                                                                            max_threshold: -0.10000000149011612f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0f64,
                                                                            max_threshold: 0.4000000059604645f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::SULFUR.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                                                            min_threshold: 0.4000000059604645f64,
                                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CINNABAR.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::ICE_CAVES,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Sequence(SequenceMaterialRule {
                                                                sequence: &[
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.6000000238418579f64,
                                                                            max_threshold: -0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: -0.5f64,
                                                                            max_threshold: 0.20000000298023224f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.20000000298023224f64,
                                                                            max_threshold: 0.30000001192092896f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.30000001192092896f64,
                                                                            max_threshold: 0.5f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::PACKED_ICE.default_state,
                                                                        }),
                                                                    }),
                                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                                            noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                                                            min_threshold: 0.5f64,
                                                                            max_threshold: 0.699999988079071f64,
                                                                        }),
                                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                            result_state: crate::Block::CALCITE.default_state,
                                                                        }),
                                                                    }),
                                                                ],
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::STONE.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                }),
                                                MaterialRule::Condition(ConditionMaterialRule {
                                                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                        biome_is: &[
                                                            &crate::biome::Biome::MANGROVE_SWAMP,
                                                        ],
                                                    }),
                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                        result_state: crate::Block::MUD.default_state,
                                                    }),
                                                }),
                                            ],
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_SAVANNA,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                    noise: DoublePerlinNoiseParameters::SURFACE,
                                                    min_threshold: 0.21212121212121213f64,
                                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                }),
                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                    result_state: crate::Block::STONE.default_state,
                                                }),
                                            }),
                                        }),
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                                biome_is: &[
                                                    &crate::biome::Biome::WINDSWEPT_GRAVELLY_HILLS,
                                                ],
                                            }),
                                            then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                sequence: &[
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.24242424242424243f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                                            sequence: &[
                                                                MaterialRule::Condition(ConditionMaterialRule {
                                                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                        offset: 0i32,
                                                                        add_surface_depth: false,
                                                                        secondary_depth_range: 0i32,
                                                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                    }),
                                                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                        result_state: crate::Block::STONE.default_state,
                                                                    }),
                                                                }),
                                                                MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::GRAVEL.default_state,
                                                                }),
                                                            ],
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: 0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::STONE.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Condition(ConditionMaterialRule {
                                                        if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                                            noise: DoublePerlinNoiseParameters::SURFACE,
                                                            min_threshold: -0.12121212121212122f64,
                                                            max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                                        }),
                                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                                            result_state: crate::Block::DIRT.default_state,
                                                        }),
                                                    }),
                                                    MaterialRule::Sequence(SequenceMaterialRule {
                                                        sequence: &[
                                                            MaterialRule::Condition(ConditionMaterialRule {
                                                                if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                                    offset: 0i32,
                                                                    add_surface_depth: false,
                                                                    secondary_depth_range: 0i32,
                                                                    surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                                                }),
                                                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                                                    result_state: crate::Block::STONE.default_state,
                                                                }),
                                                            }),
                                                            MaterialRule::Block(BlockMaterialRule {
                                                                result_state: crate::Block::GRAVEL.default_state,
                                                            }),
                                                        ],
                                                    }),
                                                ],
                                            }),
                                        }),
                                        MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::DIRT.default_state,
                                        }),
                                    ],
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[
                                        &crate::biome::Biome::WARM_OCEAN,
                                        &crate::biome::Biome::BEACH,
                                        &crate::biome::Biome::SNOWY_BEACH,
                                    ],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: true,
                                        secondary_depth_range: 6i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::SANDSTONE.default_state,
                                    }),
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[&crate::biome::Biome::DESERT],
                                }),
                                then_run: &MaterialRule::Condition(ConditionMaterialRule {
                                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                        offset: 0i32,
                                        add_surface_depth: true,
                                        secondary_depth_range: 30i32,
                                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                                    }),
                                    then_run: &MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::SANDSTONE.default_state,
                                    }),
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                        offset: 0i32,
                        add_surface_depth: false,
                        secondary_depth_range: 0i32,
                        surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Floor,
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[
                                        &crate::biome::Biome::FROZEN_PEAKS,
                                        &crate::biome::Biome::JAGGED_PEAKS,
                                    ],
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::STONE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                                    biome_is: &[
                                        &crate::biome::Biome::WARM_OCEAN,
                                        &crate::biome::Biome::LUKEWARM_OCEAN,
                                        &crate::biome::Biome::DEEP_LUKEWARM_OCEAN,
                                    ],
                                }),
                                then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                                    sequence: &[
                                        MaterialRule::Condition(ConditionMaterialRule {
                                            if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                                offset: 0i32,
                                                add_surface_depth: false,
                                                secondary_depth_range: 0i32,
                                                surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                            }),
                                            then_run: &MaterialRule::Block(BlockMaterialRule {
                                                result_state: crate::Block::SANDSTONE.default_state,
                                            }),
                                        }),
                                        MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::SAND.default_state,
                                        }),
                                    ],
                                }),
                            }),
                            MaterialRule::Sequence(SequenceMaterialRule {
                                sequence: &[
                                    MaterialRule::Condition(ConditionMaterialRule {
                                        if_true: MaterialCondition::StoneDepth(StoneDepthMaterialCondition {
                                            offset: 0i32,
                                            add_surface_depth: false,
                                            secondary_depth_range: 0i32,
                                            surface_type: pumpkin_util::math::vertical_surface_type::VerticalSurfaceType::Ceiling,
                                        }),
                                        then_run: &MaterialRule::Block(BlockMaterialRule {
                                            result_state: crate::Block::STONE.default_state,
                                        }),
                                    }),
                                    MaterialRule::Block(BlockMaterialRule {
                                        result_state: crate::Block::GRAVEL.default_state,
                                    }),
                                ],
                            }),
                        ],
                    }),
                }),
            ],
        }),
        MaterialRule::Sequence(SequenceMaterialRule {
            sequence: &[
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[&crate::biome::Biome::SULFUR_CAVES],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: -0.4000000059604645f64,
                                    max_threshold: -0.10000000149011612f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CINNABAR.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: 0f64,
                                    max_threshold: 0.4000000059604645f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::SULFUR.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::SULFUR_CAVE_GRADIENT,
                                    min_threshold: 0.4000000059604645f64,
                                    max_threshold: 179769313486231570000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CINNABAR.default_state,
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::Biome(BiomeMaterialCondition {
                        biome_is: &[&crate::biome::Biome::ICE_CAVES],
                    }),
                    then_run: &MaterialRule::Sequence(SequenceMaterialRule {
                        sequence: &[
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: -0.6000000238418579f64,
                                    max_threshold: -0.5f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: -0.5f64,
                                    max_threshold: 0.20000000298023224f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::PACKED_ICE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.20000000298023224f64,
                                    max_threshold: 0.30000001192092896f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.30000001192092896f64,
                                    max_threshold: 0.5f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::PACKED_ICE.default_state,
                                }),
                            }),
                            MaterialRule::Condition(ConditionMaterialRule {
                                if_true: MaterialCondition::NoiseThreshold(NoiseThresholdMaterialCondition {
                                    noise: DoublePerlinNoiseParameters::ICE_CAVE_GRADIENT,
                                    min_threshold: 0.5f64,
                                    max_threshold: 0.699999988079071f64,
                                }),
                                then_run: &MaterialRule::Block(BlockMaterialRule {
                                    result_state: crate::Block::CALCITE.default_state,
                                }),
                            }),
                        ],
                    }),
                }),
                MaterialRule::Condition(ConditionMaterialRule {
                    if_true: MaterialCondition::VerticalGradient(VerticalGradientMaterialCondition {
                        random_lo: 10411719568726253007u64,
                        random_hi: 14964796469053385315u64,
                        true_at_and_below: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                            absolute: 0i16,
                        }),
                        false_at_and_above: YOffset::Absolute(pumpkin_util::y_offset::Absolute {
                            absolute: 8i16,
                        }),
                    }),
                    then_run: &MaterialRule::Block(BlockMaterialRule {
                        result_state: crate::Block::DEEPSLATE.default_state,
                    }),
                }),
            ],
        }),
        MaterialRule::Block(BlockMaterialRule { result_state: crate::Block::STONE.default_state }),
    ],
});
