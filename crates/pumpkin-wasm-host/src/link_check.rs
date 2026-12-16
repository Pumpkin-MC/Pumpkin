//! Checks that the host links every function each API version's `plugin` world imports, and calls
//! its exports, in the shapes that version declares. A v0.3 change that breaks a function or type
//! v0.2 shares, without a v0.2 shim for it, fails here rather than when a v0.2 Wasm plugin is
//! loaded.

use std::path::Path;

use wasmtime::component::{Component, InstancePre, Linker};
use wasmtime::{Config, Engine};
use wit_component::{
    ComponentEncoder, IndexType, StringEncoding, dummy_module, embed_component_metadata,
};
use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A component that imports everything the `plugin` world of `version` imports, and does nothing.
fn importing_component(version: &str) -> Result<Vec<u8>> {
    let wit = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../pumpkin-plugin-wit")
        .join(version);
    let mut resolve = Resolve::new();
    let (package, _) = resolve.push_path(&wit)?;
    let world = resolve.select_world(&[package], Some("plugin"))?;
    let abi = ManglingAndAbi::Legacy(LiftLowerAbi::Sync);
    let mut module = dummy_module(&resolve, world, abi, IndexType::I32);
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)?;
    Ok(ComponentEncoder::default()
        .module(&module)?
        .validate(true)
        .encode()?)
}

use crate::{add_to_linker, bindings, state::PluginHostState};

fn link(version: &str) -> Result<InstancePre<PluginHostState>> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    let engine = Engine::new(&config)?;
    let mut linker = Linker::<PluginHostState>::new(&engine);
    add_to_linker(&mut linker)?;
    let component = Component::new(&engine, importing_component(version)?)?;
    Ok(linker.instantiate_pre(&component)?)
}

#[test]
fn links_v0_2() -> Result<()> {
    bindings::v0_2::PluginPre::new(link("v0.2")?)?;
    Ok(())
}

#[test]
fn links_v0_3() -> Result<()> {
    bindings::PluginPre::new(link("v0.3")?)?;
    Ok(())
}
