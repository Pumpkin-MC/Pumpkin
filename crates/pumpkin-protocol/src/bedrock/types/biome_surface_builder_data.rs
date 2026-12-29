use crate::{
    bedrock::types::{
        BiomeCappedSurfaceData, BiomeMesaSurfaceData, BiomeNoiseGradientSurfaceData,
        BiomeSurfaceMaterialData,
    },
    serial::PacketWrite,
};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeSurfaceBuilderData {
    pub surface_materials: Option<BiomeSurfaceMaterialData>,
    pub has_default_overworld_surface: bool,
    pub has_swamp_surface: bool,
    pub has_frozen_ocean_surface: bool,
    pub has_the_end_surface: bool,
    pub mesa_surface: Option<BiomeMesaSurfaceData>,
    pub capped_surface: Option<BiomeCappedSurfaceData>,
    pub noise_gradient_surface: Option<BiomeNoiseGradientSurfaceData>,
}

impl From<&generated::BiomeSurfaceBuilderData> for BiomeSurfaceBuilderData {
    fn from(data: &generated::BiomeSurfaceBuilderData) -> Self {
        Self {
            surface_materials: data.surface_materials.as_ref().map(Into::into),
            has_default_overworld_surface: data.has_default_overworld_surface,
            has_swamp_surface: data.has_swamp_surface,
            has_frozen_ocean_surface: data.has_frozen_ocean_surface,
            has_the_end_surface: data.has_the_end_surface,
            mesa_surface: data.mesa_surface.as_ref().map(Into::into),
            capped_surface: data.capped_surface.as_ref().map(Into::into),
            noise_gradient_surface: data.noise_gradient_surface.as_ref().map(Into::into),
        }
    }
}
