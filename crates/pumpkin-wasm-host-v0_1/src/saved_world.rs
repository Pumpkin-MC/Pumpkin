//! Optional host-only extension. Existing Pumpkin component interfaces remain unchanged.
use std::{sync::Arc, time::Duration};
use pumpkin_core::{plugin::permissions::WORLD_SAVED_READ, world::World};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_wasm_host_common::state::PluginHostState;
use pumpkin_world::chunk::format::anvil::SingleChunkDataSerializer;
use wasmtime::component::{HasSelf, Linker};

wasmtime::component::bindgen!({
    path: "../pumpkin-plugin-wit/saved-world",
    world: "saved-world-extension",
    imports: { default: async | trappable },
});
use pumpkin::saved_world::storage::{Host, ReadError, RegionPosition};

const MAX_NBT: usize = 16 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn add_to_linker(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
    SavedWorldExtension::add_to_linker::<_, HasSelf<_>>(linker, |state| state)
}

fn find_world(state: &PluginHostState, id: &str, dimension: &str) -> Result<Arc<World>, ReadError> {
    // Metadata alone is not authorization. Require an explicit per-plugin grant,
    // and honor both global and per-plugin block lists. No access during bootstrap.
    let server = state.server.as_ref().ok_or(ReadError::Denied)?;
    let name = state.name.as_ref().ok_or(ReadError::Denied)?;
    let config = &server.advanced_config.plugins;
    let grant = config.overrides.get(name).ok_or(ReadError::Denied)?;
    if !state.permissions.iter().any(|p| p == WORLD_SAVED_READ)
        || !grant.allowed_permissions.iter().any(|p| p == WORLD_SAVED_READ)
        || config.blocked_permissions.iter().any(|p| p == WORLD_SAVED_READ)
        || grant.blocked_permissions.iter().any(|p| p == WORLD_SAVED_READ)
    { return Err(ReadError::Denied); }
    if id.len() > 256 || dimension.len() > 256 { return Err(ReadError::WorldNotFound); }
    server.worlds.load().iter().find(|w| {
        w.get_world_name() == id && w.dimension.minecraft_name == dimension
    }).cloned().ok_or(ReadError::WorldNotFound)
}

fn valid_region(x: i32, z: i32) -> bool {
    x.unsigned_abs() <= 58_594 && z.unsigned_abs() <= 58_594
}

impl Host for PluginHostState {
    async fn list_regions(&mut self, world_id: String, dimension: String)
        -> wasmtime::Result<Result<Vec<RegionPosition>, ReadError>> {
        let world = match find_world(self, &world_id, &dimension) { Ok(w) => w, Err(e) => return Ok(Err(e)) };
        let result = tokio::time::timeout(IO_TIMEOUT, world.level.list_saved_regions()).await;
        Ok(match result {
            Ok(Ok(regions)) => Ok(regions.into_iter().map(|p| RegionPosition { x: p.x, z: p.y }).collect()),
            Ok(Err(e)) => { tracing::warn!("saved-world list_regions world={world_id} dimension={dimension}: {e:?}"); Err(ReadError::StorageError) },
            Err(_) => { tracing::warn!("saved-world list_regions timeout world={world_id} dimension={dimension}"); Err(ReadError::Timeout) },
        })
    }

    async fn list_chunk_slots(&mut self, world_id: String, dimension: String, region_x: i32, region_z: i32)
        -> wasmtime::Result<Result<Vec<u16>, ReadError>> {
        let world = match find_world(self, &world_id, &dimension) { Ok(w) => w, Err(e) => return Ok(Err(e)) };
        if !valid_region(region_x, region_z) { return Ok(Err(ReadError::InvalidCoordinate)); }
        Ok(match tokio::time::timeout(IO_TIMEOUT, world.level.list_saved_chunk_slots(Vector2::new(region_x, region_z))).await {
            Ok(Ok(slots)) => Ok(slots),
            Ok(Err(e)) => { tracing::warn!("saved-world list_chunk_slots world={world_id} dimension={dimension} region=({region_x},{region_z}): {e:?}"); Err(ReadError::StorageError) },
            Err(_) => { tracing::warn!("saved-world list_chunk_slots timeout world={world_id} dimension={dimension} region=({region_x},{region_z})"); Err(ReadError::Timeout) },
        })
    }

    async fn read_chunk_nbt(&mut self, world_id: String, dimension: String, chunk_x: i32, chunk_z: i32)
        -> wasmtime::Result<Result<Option<Vec<u8>>, ReadError>> {
        let world = match find_world(self, &world_id, &dimension) { Ok(w) => w, Err(e) => return Ok(Err(e)) };
        if !valid_region(chunk_x.div_euclid(32), chunk_z.div_euclid(32)) { return Ok(Err(ReadError::InvalidCoordinate)); }
        let chunk = match tokio::time::timeout(IO_TIMEOUT, world.level.read_saved_chunk(Vector2::new(chunk_x, chunk_z))).await {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => return Ok(Ok(None)),
            Ok(Err(e)) => { tracing::warn!("saved-world read_chunk_nbt world={world_id} dimension={dimension} chunk=({chunk_x},{chunk_z}): {e:?}"); return Ok(Err(ReadError::StorageError)); },
            Err(_) => { tracing::warn!("saved-world read_chunk_nbt timeout world={world_id} dimension={dimension} chunk=({chunk_x},{chunk_z})"); return Ok(Err(ReadError::Timeout)); },
        };
        // Serialize an independent storage snapshot, not a loaded-world resource.
        // The size limit bounds the guest transfer, not the host decoder allocation.
        let result = tokio::task::spawn_blocking(move || {
            let bytes = chunk.to_bytes().map_err(|e| { tracing::warn!("saved-world serialize world={world_id} dimension={dimension} chunk=({chunk_x},{chunk_z}): {e:?}"); ReadError::StorageError })?;
            if bytes.len() > MAX_NBT { return Err(ReadError::TooLarge); }
            Ok(Some(bytes.to_vec()))
        }).await;
        Ok(result.unwrap_or_else(|e| { tracing::warn!("saved-world serialization task chunk=({chunk_x},{chunk_z}): {e:?}"); Err(ReadError::StorageError) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_world_denies_bootstrap() {
        assert!(matches!(find_world(&PluginHostState::new(), "world", "minecraft:overworld"), Err(ReadError::Denied)));
    }
    #[test]
    fn saved_world_coordinate_bounds() {
        assert!(valid_region(-58_594, 58_594));
        assert!(!valid_region(i32::MIN, 0));
        assert!(!valid_region(0, 58_595));
    }
}
