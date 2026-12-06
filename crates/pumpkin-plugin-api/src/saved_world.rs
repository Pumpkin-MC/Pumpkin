//! Optional saved-world storage extension (requires a compatible Pumpkin host).
//!
//! Enable the `saved-world` Cargo feature and request `world.saved.read` in
//! plugin metadata. The server administrator must explicitly grant it to the plugin.
//! Calls do not load or generate terrain. NBT can contain block entity data.
#[allow(missing_docs)]
mod bindings {
    wit_bindgen::generate!({
        path: "../pumpkin-plugin-wit/saved-world",
        world: "saved-world-extension",
    });
}

/// Coordinates of a saved 32-by-32 chunk region, and typed storage errors.
pub use bindings::pumpkin::saved_world::storage::{ReadError, RegionPosition};

/// List existing regions in a world dimension.
pub fn list_regions(world_id: &str, dimension: &str) -> Result<Vec<RegionPosition>, ReadError> {
    bindings::pumpkin::saved_world::storage::list_regions(world_id, dimension)
}

/// List existing slots (0..1024, X fastest) in a saved region.
pub fn list_chunk_slots(world_id: &str, dimension: &str, region_x: i32, region_z: i32) -> Result<Vec<u16>, ReadError> {
    bindings::pumpkin::saved_world::storage::list_chunk_slots(world_id, dimension, region_x, region_z)
}

/// Read an independent, uncompressed Java NBT snapshot, or None if absent.
pub fn read_chunk_nbt(world_id: &str, dimension: &str, chunk_x: i32, chunk_z: i32) -> Result<Option<Vec<u8>>, ReadError> {
    bindings::pumpkin::saved_world::storage::read_chunk_nbt(world_id, dimension, chunk_x, chunk_z)
}
