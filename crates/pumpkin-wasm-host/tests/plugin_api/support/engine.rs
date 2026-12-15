use wasmtime::{Config, Engine};

#[must_use]
pub fn controlled_engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    Engine::new(&config).expect("fixture Wasmtime engine")
}
