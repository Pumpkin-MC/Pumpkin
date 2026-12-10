//! High-level guest-side chunk, surface, blending, scatter, stamping, and caching helpers.
//!
//! All helpers in this module run purely in guest code on top of the existing bulk C ABI
//! (`set_section_blocks`, `set_column_blocks`, `set_blocks_batch`, `set_neighbor_blocks_batch`).
//!
//! C workers get the same helpers from `include/pumpkin_worldgen_helpers.h`, except
//! [`ChunkColumnCache`] and [`define_blocks!`](crate::define_blocks), which are Rust-only.
//! In C, `pumpkin_blend_grid` caps `radius` at `PUMPKIN_BLEND_MAX_RADIUS` (default `8`,
//! configurable before including the header) and returns `false` when exceeded.

pub mod biome_blend;
pub mod cache;
pub mod padded;
pub mod scatter;
pub mod section;
pub mod stamp;
pub mod surface;

pub use biome_blend::BiomeBlender;
pub use cache::ChunkColumnCache;
pub use padded::PaddedColumns;
pub use scatter::FeatureScatter;
pub use section::{HeightmapChunkBuilder, SECTION_VOLUME, SectionWriter};
pub use stamp::StampBuilder;
pub use surface::{ColumnSurface, SurfacePainter};
