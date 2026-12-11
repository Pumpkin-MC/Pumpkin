use pumpkin_plugin_api::{
    IntoBlockKey,
    host::world::ChunkBuffer,
    worldgen::{ChunkGenerator, register_chunk_generator},
};

struct Flat;

impl ChunkGenerator for Flat {
    async fn generate_surface(&self, chunk: ChunkBuffer) {
        chunk.fill_layer(chunk.get_min_y(), 1);
    }
}

pub(crate) fn register() {
    assert_eq!("stone".into_block_key(), "minecraft:stone");
    assert_eq!("custom:block".into_block_key(), "custom:block");
    register_chunk_generator(Flat);
}
