"""Run with python3 and the wasm32-wasip3 target installed. Builds in a private workspace."""

import json
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TARGET = "wasm32-wasip3"


def replace(path, old, new):
    text = path.read_text()
    assert old in text, path
    path.write_text(text.replace(old, new))


def run_server(server, binary, *, wait_for=()):
    (server / "pumpkin.toml").write_text(
        '[networking.java]\naddress="127.0.0.1:0"\n[networking.bedrock]\nenabled=false\n'
        '[telemetry]\nenabled=false\n'
    )
    markers = ("Server is now running", *wait_for)
    log = server / "run.log"
    with log.open("w") as output, subprocess.Popen(
        [binary], cwd=server, stdin=subprocess.PIPE,
        stdout=output, stderr=subprocess.STDOUT,
    ) as child:
        try:
            for _ in range(240):
                text = log.read_text()
                if child.poll() is not None or all(marker in text for marker in markers):
                    break
                time.sleep(0.5)
            child.communicate(b"plugins\nstop\n", timeout=60)
        finally:
            if child.poll() is None:
                child.kill()
    text = log.read_text()
    assert child.returncode == 0 and all(marker in text for marker in markers), text
    return text


def copy_workspace(work):
    for name in ("tools", "crates", "assets"):
        shutil.copytree(ROOT / name, work / name)
    for name in ("Cargo.lock", "Cargo.toml", "rust-toolchain.toml"):
        shutil.copy(ROOT / name, work)


def run(work):
    copy_workspace(work)

    def cargo(command, *args):
        subprocess.run(
            ["cargo", command, "--locked", "--target-dir", work / "target", *args],
            cwd=work, check=True,
        )

    def codegen(*args):
        cargo("run", "-p", "pumpkin-codegen", "--", *args)

    server = work / "run"
    plugins = server / "plugins"
    plugins.mkdir(parents=True)
    sdk = work / "crates/pumpkin-plugin-api"

    logging = work / "crates/pumpkin-plugin-host/src/logging.rs"
    with logging.open("a") as code:
        code.write("""
#[api]
pub enum Action { Read, Skip }
#[api]
pub struct Entry { pub id: u32, pub action: Action }
#[api]
pub fn round_trip(entries: Vec<Option<Entry>>) -> Vec<Option<Entry>> {
    entries.into_iter().map(|e| e.map(|mut entry| {
        entry.id += 1;
        entry
    })).collect()
}
""")
    codegen("event-wit-sync")

    def guest(name, method):
        check = """        let value = logging::round_trip(&[None, Some(logging::Entry {
            id: 41, action: logging::Action::ACTION,
        })]);
        assert!(matches!(value.as_slice(), [None, Some(logging::Entry {
            id: 42, action: logging::Action::ACTION,
        })]));
        use pumpkin_plugin_api::{ItemStack, TextComponent, common::NbtTree};
        let stack = ItemStack::new("minecraft:stone", 3);
        let copy = stack.clone().await;
        stack.set_count(7).await;
        assert_eq!(stack.get_count().await, 7);
        assert_eq!(copy.get_count().await, 3);
        assert!(stack.is_similar(copy).await);
        stack.set_lore(vec![TextComponent::text("hello")]).await;
        assert_eq!(stack.get_lore().await.len(), 1);
        let invalid = NbtTree { root: 1, tags: vec![] };
        assert!(ItemStack::from_nbt(&invalid).is_none());
        assert!(stack.set_raw_custom_data(invalid).await.is_err());
        use pumpkin_plugin_api::{Screen, host::gui::Gui};
        let gui = Gui::new(Screen::Generic9x1, TextComponent::text("Storage"));
        let inventory = gui.get_inventory().await;
        inventory.set_storage_contents(vec![None, Some(stack), None]).await;
        assert_eq!(gui.get_item(1).await.unwrap().get_count().await, 7);
        let slots = inventory.get_storage_contents();
        assert_eq!(slots.len(), 9);
        assert!(slots[0].is_none() && slots[2].is_none());
        gui.clear_items().await;
        drop(gui);
        assert!(inventory.is_empty());
        inventory.set_storage_contents(slots).await;
        assert_eq!(inventory.count_item("stone"), 7);
""" if name != "forbiddenprobe" else ""
        if name == "midprobe":
            check = check.replace("id:", "stamp: 7, serial:")
        elif name == "newprobe":
            check = check.replace("id:", "stamp: 7, number:")
        (sdk / "tests/fixture/component.rs").write_text("""
use pumpkin_plugin_api::{Context, Plugin, PluginMetadata, Result, register_plugin, host::logging};
struct Probe;
impl Plugin for Probe {
    fn new() -> Self { Self }
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "NAME".into(), version: "1.0.0".into(), authors: vec![],
            description: "Cross minor probe".into(), dependencies: vec![], permissions: vec![],
        }
    }
    async fn on_load(&self, _context: Context) -> Result<()> {
CHECK        let limit = pumpkin_plugin_api::server_status::get_max_players();
        logging::METHOD(logging::Level::Info, &format!("NAME limit={limit}"));
        Ok(())
    }
}
register_plugin!(Probe);
""".replace("CHECK", check).replace("NAME", name).replace("METHOD", method).replace("ACTION", "Read" if method == "log" else "Inspect"))
        cargo("build", "-p", "pumpkin-plugin-api", "--target", TARGET, "--example", "component_fixture")
        shutil.copy(work / "target" / TARGET / "debug/examples/component_fixture.wasm",
                    plugins / (name + ".wasm"))

    guest("oldprobe", "log")
    codegen("api", "freeze", "0.2")
    codegen("api", "new", "0.3")
    compiler = work / "tools/pumpkin-api-compiler"
    replace(compiler / "src/lib.rs", "active_contract!(0, 2)", "active_contract!(0, 3)")
    replace(sdk / "src/logging.rs", "LogLevel, log}", "LogLevel, write as log}")
    replace(work / "crates/pumpkin-plugin-host/src/logging.rs", "pub fn log(", "pub fn write(")
    replace(logging, "Action { Read, Skip }", "Action { Skip, Inspect }")
    replace(logging, "pub id: u32, pub action: Action", "pub action: Action, pub serial: u64, pub stamp: u8")
    replace(logging, "entry.id += 1;", "assert_eq!(entry.stamp, 7); entry.serial += 1;")
    adapters = work / "crates/pumpkin-wasm-host/src/runtime/migrations.rs"
    with adapters.open("a") as code:
        code.write("""
pub(super) fn widen(value: u32) -> u64 { value.into() }
pub(super) fn narrow(value: u64) -> u32 { value.try_into().unwrap() }
pub(super) fn widen_stamp(value: u8) -> u16 { value.into() }
pub(super) fn narrow_stamp(value: u16) -> u8 { value.try_into().unwrap() }
use super::v0_2_logging::Action as Old;
use crate::pumpkin::plugin::logging::Action;
pub(super) fn upgrade(value: Old) -> Action {
    match value { Old::Read => Action::Inspect, Old::Skip => Action::Skip }
}
pub(super) fn downgrade(value: Action) -> Old {
    match value { Action::Inspect => Old::Read, Action::Skip => Old::Skip }
}
""")
    path = compiler / "contracts/v0_3/migration.json"
    codegen("event-wit-sync")
    draft = subprocess.check_output(
        ["cargo", "run", "--locked", "--target-dir", work / "target", "-p",
         "pumpkin-codegen", "--", "api", "draft", "0.3"], cwd=work, text=True,
    )
    assert "pumpkin:plugin/logging/log" in draft, draft
    migration = json.loads(path.read_text())
    migration["rules"]["renames"]["pumpkin:plugin/logging/log"] = "pumpkin:plugin/logging/write"
    assert "type:entry/id" in draft and "round-trip" in draft, draft
    entry = "pumpkin:plugin/logging/type:entry"
    migration["rules"]["creates"] = ["pumpkin:plugin/logging/round-trip"]
    migration["rules"]["defaults"][entry + "/stamp"] = 7
    migration["rules"]["type_adapters"] = {
        entry: {"fields": {"id": {"rename": "serial", "to_current": "widen", "to_legacy": "narrow"}}},
        "pumpkin:plugin/logging/type:action": {
            "to_current": "upgrade", "to_legacy": "downgrade",
        },
    }
    path.write_text(json.dumps(migration))
    codegen("api", "check")
    guest("midprobe", "write")
    codegen("api", "freeze", "0.3")
    codegen("api", "new", "0.4")
    replace(compiler / "src/lib.rs", "active_contract!(0, 3)", "active_contract!(0, 4)")
    replace(logging, "pub action: Action, pub serial: u64, pub stamp: u8",
            "pub number: u64, pub stamp: u16, pub action: Action")
    replace(logging, "entry.serial", "entry.number")
    path = compiler / "contracts/v0_4/migration.json"
    migration = json.loads(path.read_text())
    migration["rules"]["type_adapters"] = {entry: {"fields": {
        "serial": {"rename": "number"},
        "stamp": {"to_current": "widen_stamp", "to_legacy": "narrow_stamp"},
    }}}
    path.write_text(json.dumps(migration))
    codegen("event-wit-sync")
    codegen("api", "check")
    guest("newprobe", "write")
    # All imports and exports must claim the same old version. Otherwise
    # the mixed-version guard would reject the guest before linking.
    guest("forbiddenprobe", "write")
    probe = plugins / "forbiddenprobe.wasm"
    data = probe.read_bytes()
    assert b"pumpkin:plugin/logging@0.4.0" in data
    probe.write_bytes(re.sub(rb"(pumpkin:plugin/[a-z0-9-]+)@0\.4\.0", rb"\1@0.2.0", data))
    cargo("build", "-p", "pumpkin")
    text = run_server(server, work / "target/debug/pumpkin")
    assert "Plugins (3)" in text, text
    assert "forbiddenprobe limit=" not in text and "forbiddenprobe" in text, text
    assert "mixed plugin versions" not in text and "pumpkin:plugin/logging@0.2.0" in text, text
    assert "midprobe limit=" in text and "oldprobe limit=" in text and "newprobe limit=" in text, text


if __name__ == "__main__":
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as directory:
        run(Path(directory))
