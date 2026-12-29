use crate::{
    bedrock::types::{
        BiomeClimateData, BiomeConsolidatedFeaturesData, BiomeLegacyWorldGenRulesData,
        BiomeMountainParamsData, BiomeMultinoiseGenRulesData, BiomeOverworldGenRulesData,
        BiomeReplacementsData, BiomeSurfaceBuilderData, BiomeSurfaceMaterialAdjustmentData,
        VillageType,
    },
    serial::PacketWrite,
};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeDefinitionChunkGenData {
    pub climate: Option<BiomeClimateData>,
    pub consolidated_features: Option<BiomeConsolidatedFeaturesData>,
    pub mountain_params: Option<BiomeMountainParamsData>,
    pub surface_material_adjustment: Option<BiomeSurfaceMaterialAdjustmentData>,
    pub overworld_gen_rules: Option<BiomeOverworldGenRulesData>,
    pub multinoise_gen_rules: Option<BiomeMultinoiseGenRulesData>,
    pub legacy_world_gen_rules: Option<BiomeLegacyWorldGenRulesData>,
    pub replacement_biomes: Option<BiomeReplacementsData>,
    pub village_type: Option<VillageType>,
    pub surface_builder_data: Option<BiomeSurfaceBuilderData>,
    pub sub_surface_builder_data: Option<BiomeSurfaceBuilderData>,
}

impl From<&generated::BiomeDefinitionChunkGenData> for BiomeDefinitionChunkGenData {
    fn from(data: &generated::BiomeDefinitionChunkGenData) -> Self {
        Self {
            climate: data.climate.as_ref().map(Into::into),
            consolidated_features: data.consolidated_features.map(Into::into),
            mountain_params: data.mountain_params.as_ref().map(Into::into),
            surface_material_adjustment: data.surface_material_adjustment.map(Into::into),
            overworld_gen_rules: data.overworld_gen_rules.as_ref().map(Into::into),
            multinoise_gen_rules: data.multinoise_gen_rules.as_ref().map(Into::into),
            legacy_world_gen_rules: data.legacy_world_gen_rules.as_ref().map(Into::into),
            replacement_biomes: data.replacement_biomes.map(Into::into),
            village_type: data.village_type.as_ref().map(Into::into),
            surface_builder_data: data.surface_builder_data.as_ref().map(Into::into),
            sub_surface_builder_data: data.sub_surface_builder_data.as_ref().map(Into::into),
        }
    }
}
