import unittest
from pathlib import Path

from ci_packages import cargo_metadata, has_wit_changes, package_graph, select_packages


class PluginInputs(unittest.TestCase):
    def test_source_dependencies(self):
        roots, graph = package_graph(*cargo_metadata())
        for source in (
            "crates/pumpkin-plugin-host/src/ipc.rs",
            "crates/pumpkin-core/src/plugin/api/events/player/player_join.rs",
            "crates/pumpkin-util/src/text/mod.rs",
            "crates/pumpkin-plugin-wit/v0.3/player.wit",
            "tools/pumpkin-api-compiler/src/api.rs",
        ):
            with self.subTest(source=source):
                selected, full, _ = select_packages([Path(source)], roots, graph)
                self.assertFalse(full)
                for name in ("pumpkin-api-compiler", "pumpkin-plugin-api", "pumpkin-wasm-host"):
                    self.assertIn(name, selected)

    def test_sdk_generated_changes_trigger_wit_check(self):
        for source in (
            "crates/pumpkin-plugin-api/wit/plugin.wit",
            "crates/pumpkin-plugin-api/src/generated/sdk.rs",
            "crates/pumpkin-plugin-api/src/generated/bindings.rs",
            "crates/pumpkin-plugin-api/bindings.rs.in",
            "crates/pumpkin-wasm-host/src/runtime/migrations.rs",
        ):
            with self.subTest(source=source):
                self.assertTrue(has_wit_changes([Path(source)]))
        self.assertFalse(has_wit_changes([Path("crates/pumpkin-plugin-api/src/team.rs")]))


if __name__ == "__main__":
    unittest.main()
