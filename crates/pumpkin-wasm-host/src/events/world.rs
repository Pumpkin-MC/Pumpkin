use pumpkin_world::chunk::ChunkData;

// v0.2 reconstructs a synthetic chunk from the two coordinates on replacement.
pub(super) fn chunk(x: i32, z: i32) -> ChunkData {
    let mut chunk = ChunkData::empty(x, z);
    chunk.status = pumpkin_data::chunk::ChunkStatus::Empty;
    chunk
}
