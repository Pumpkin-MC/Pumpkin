//! API v0.2, run on the v0.3 host.
//!
//! Most v0.2 functions have the same shape as their v0.3 counterpart, so they are the v0.3 host
//! functions under the v0.2 interface names. The rest are in [`shims`], which converts their
//! values with [`uplift::Uplift`] and calls the v0.3 function.

pub mod handles;
mod registry;
pub mod shims;
mod types;
mod uplift;

use wasmtime::component::{HasSelf, Linker};

pub use types::*;

use crate::state::PluginHostState;

/// Registers a shim as the import `$name`, the way Wasmtime registers a host function with the
/// same call mode: `sync` passes the plugin state, `async` an accessor.
macro_rules! wrap {
    ($inst:expr, $name:literal, sync $shim:path, ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?) => {
        $inst.func_wrap(
            $name,
            |mut store: ::wasmtime::StoreContextMut<'_, $crate::state::PluginHostState>,
             ($($arg,)*): ($($ty,)*)| {
                $crate::v0_2::wrap!(@ret $shim(store.data_mut(), $($arg),*) $(, $ret)?)
            },
        )?
    };
    ($inst:expr, $name:literal, async $shim:path, ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?) => {
        $inst.func_wrap_concurrent(
            $name,
            |accessor: &::wasmtime::component::Accessor<$crate::state::PluginHostState>,
             ($($arg,)*): ($($ty,)*)| {
                ::std::boxed::Box::pin(async move {
                    let accessor = accessor.with_getter::<::wasmtime::component::HasSelf<_>>(
                        |state| state,
                    );
                    $crate::v0_2::wrap!(@ret $shim(&accessor, $($arg),*).await $(, $ret)?)
                })
            },
        )?
    };
    (@ret $call:expr) => { $call };
    (@ret $call:expr, $ret:ty) => { $call.map(|result: $ret| (result,)) };
}
pub(crate) use wrap;

/// Links API v0.2's imports: each interface gets the v0.3 host functions under its v0.2 name,
/// and then the shims of the functions whose shape changed in place of their v0.3 versions.
pub fn add_to_linker(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
    link(linker)?;
    // Only the shims replace a function, so linking anything else twice is still an error.
    linker.allow_shadowing(true);
    let linked = shims::link(linker).and_then(|()| handles::link(linker));
    linker.allow_shadowing(false);
    linked
}

fn link(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
    macro_rules! link_v0_3 {
        ($($module:ident = $name:literal),* $(,)?) => {$({
            let mut inst = linker.instance(concat!("pumpkin:plugin/", $name, "@0.2.0"))?;
            crate::pumpkin::plugin::$module::add_to_linker_instance::<
                PluginHostState,
                HasSelf<PluginHostState>,
            >(&mut inst, |state| state)?;
        })*};
    }
    link_v0_3!(
        advancement = "advancement",
        bedrock_packets = "bedrock-packets",
        block_entity = "block-entity",
        boss_bar = "boss-bar",
        command = "command",
        common = "common",
        context = "context",
        datapack = "datapack",
        display = "display",
        enchantments = "enchantments",
        entity = "entity",
        event = "event",
        forms = "forms",
        gametest = "gametest",
        gui = "gui",
        i18n = "i18n",
        inventory = "inventory",
        ipc = "ipc",
        item_stack = "item-stack",
        java_dialogs = "java-dialogs",
        java_packets = "java-packets",
        logging = "logging",
        permission = "permission",
        player = "player",
        recipe = "recipe",
        scheduler = "scheduler",
        scoreboard = "scoreboard",
        server = "server",
        status_effect = "status-effect",
        text = "text",
        uuid = "uuid",
        world = "world",
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// FNV-1a over every file of the v0.2 WIT folder, by name, with line endings normalized.
    const V0_2_WIT_HASH: u64 = 0x4d85_5266_cc59_b892;

    // v0.2 is released: plugins are built against exactly these files, and the shims convert
    // from exactly these types. A change belongs in a new version.
    #[test]
    fn v0_2_wit_is_unchanged() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../pumpkin-plugin-wit/v0.2");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("v0.2 WIT folder")
            .map(|entry| entry.expect("v0.2 WIT file").path())
            .collect();
        files.sort();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |bytes: &[u8]| {
            for &byte in bytes {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        for file in files {
            let name = file.file_name().expect("file name");
            feed(name.as_encoded_bytes());
            feed(&[0]);
            let contents = std::fs::read(&file).expect("v0.2 WIT file");
            let contents: Vec<u8> = contents.into_iter().filter(|&b| b != b'\r').collect();
            feed(&contents);
            feed(&[0]);
        }
        assert_eq!(hash, V0_2_WIT_HASH, "the v0.2 WIT changed");
    }
}
