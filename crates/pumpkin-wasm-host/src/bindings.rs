#![allow(clippy::empty_enums)]

include!(concat!(env!("OUT_DIR"), "/wit_path.rs"));

// Both generators derive async execution and store access from WIT.
wasm_host_bindgen!(
    world: "plugin",
    imports: { default: trappable },
    exports: { default: async | store | trappable },
);

pub mod native {
    plugin_bindgen!(pumpkin_native_wit::bindgen {
        world: "plugin",
        imports: { default: trappable },
        store_data: crate::state::PluginHostState,
    });
}
