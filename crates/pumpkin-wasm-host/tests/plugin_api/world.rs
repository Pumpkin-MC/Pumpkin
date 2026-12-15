use crate::support::controlled::{self, ChunkResource, export_func, owned};
use wasmtime::component::Val;

#[tokio::test]
async fn generation_callbacks_use_the_chunk_buffer_and_normalize_block_keys() {
    let (mut store, instance) = controlled::loaded("world").await;
    let state = std::sync::Arc::clone(store.data());
    let generate = export_func(&mut store, &instance, "handle-generate-phase");
    store
        .run_concurrent(async |accessor| {
            for phase in ["biomes", "noise", "surface", "features"] {
                generate
                    .call_concurrent(
                        accessor,
                        &[
                            Val::U32(0),
                            Val::Enum(phase.into()),
                            owned::<ChunkResource>(accessor),
                        ],
                        &mut [],
                    )
                    .await
                    .expect("generation");
            }
        })
        .await
        .expect("generation callbacks");
    assert_eq!(*state.calls.lock().expect("calls"), ["surface"]);
}
