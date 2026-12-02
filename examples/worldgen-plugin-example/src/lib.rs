#![cfg(target_family = "wasm")]

use pumpkin_plugin_api_v0_2::{
    Context, Plugin, PluginMetadata, Result, Server,
    commands::CommandHandler,
    host::{
        command::{Command, CommandError, CommandSender, ConsumedArgs},
        permission::{Permission, PermissionDefault},
        server::Dimension,
        world::{GeneratorPhases, PhaseMode},
    },
    register_plugin,
};

const WORKER_WASM: &[u8] = include_bytes!(
    "../../worldgen-worker-example/target/wasm32-wasip2/release/worldgen_worker_example.wasm"
);

const HYBRID_WORLD: &str = "hybrid_example";
const PLOT_WORLD: &str = "plot_example";
const SKY_WORLD: &str = "sky_islands";
const TERRA_WORLD: &str = "terra_overworld";

struct WorldgenExamplePlugin;

struct TeleportWorld {
    world_name: &'static str,
    pos: (f64, f64, f64),
}

impl CommandHandler for TeleportWorld {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let Some(player) = sender.as_player() else {
            return Ok(0);
        };
        let Some(target_world) = server.get_world_by_name(self.world_name) else {
            return Ok(0);
        };
        player
            .teleport_world(target_world, self.pos, None, None)
            .await;
        Ok(1)
    }
}

impl Plugin for WorldgenExamplePlugin {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "worldgen-plugin-example".into(),
            version: "0.1.0".into(),
            authors: Vec::new(),
            description:
                "Example v0.2 plugin demonstrating hybrid and full-custom worldgen workers".into(),
            dependencies: Vec::new(),
            permissions: Vec::new(),
        }
    }

    async fn on_load(&self, context: Context) -> Result<()> {
        let server = context.get_server();

        let hybrid_phases = GeneratorPhases {
            biomes: PhaseMode::Vanilla,
            noise: PhaseMode::Vanilla,
            surface: PhaseMode::Custom,
            carvers: PhaseMode::Vanilla,
            features: PhaseMode::Custom,
            vanilla_structures: true,
        };
        let _hybrid = server
            .create_world_with_worker(
                HYBRID_WORLD.to_string(),
                Dimension::Overworld,
                None,
                WORKER_WASM.to_vec(),
                vec![0],
                hybrid_phases,
            )
            .await?;

        let plot_phases = GeneratorPhases {
            biomes: PhaseMode::Custom,
            noise: PhaseMode::Custom,
            surface: PhaseMode::Skip,
            carvers: PhaseMode::Skip,
            features: PhaseMode::Skip,
            vanilla_structures: false,
        };
        let _plots = server
            .create_world_with_worker(
                PLOT_WORLD.to_string(),
                Dimension::Overworld,
                None,
                WORKER_WASM.to_vec(),
                vec![1],
                plot_phases,
            )
            .await?;

        let sky_phases = GeneratorPhases {
            biomes: PhaseMode::Custom,
            noise: PhaseMode::Custom,
            surface: PhaseMode::Custom,
            carvers: PhaseMode::Skip,
            features: PhaseMode::Custom,
            vanilla_structures: false,
        };
        let _sky = server
            .create_world_with_worker(
                SKY_WORLD.to_string(),
                Dimension::Overworld,
                None,
                WORKER_WASM.to_vec(),
                vec![2],
                sky_phases,
            )
            .await?;

        let terra_phases = GeneratorPhases {
            biomes: PhaseMode::Custom,
            noise: PhaseMode::Custom,
            surface: PhaseMode::Custom,
            carvers: PhaseMode::Skip,
            features: PhaseMode::Custom,
            vanilla_structures: false,
        };
        let _terra = server
            .create_world_with_worker(
                TERRA_WORLD.to_string(),
                Dimension::Overworld,
                None,
                WORKER_WASM.to_vec(),
                vec![3],
                terra_phases,
            )
            .await?;

        for (node, desc) in [
            (
                "worldgen-plugin-example:hybridtp",
                "Allow teleporting to hybrid_example",
            ),
            (
                "worldgen-plugin-example:plottp",
                "Allow teleporting to plot_example",
            ),
            (
                "worldgen-plugin-example:skytp",
                "Allow teleporting to sky_islands",
            ),
            (
                "worldgen-plugin-example:terratp",
                "Allow teleporting to terra_overworld",
            ),
        ] {
            context
                .register_permission(&Permission {
                    node: node.to_string(),
                    description: desc.to_string(),
                    default: PermissionDefault::Allow,
                    children: Vec::new(),
                })
                .map_err(|e| format!("failed to register permission {node}: {e}"))?;
        }

        let hybrid_cmd = Command::new(
            &["hybridtp".to_string()],
            "Teleport to the hybrid example world",
        )
        .execute(TeleportWorld {
            world_name: HYBRID_WORLD,
            pos: (0.5, 100.0, 0.5),
        });
        context.register_command(hybrid_cmd, "worldgen-plugin-example:hybridtp");

        let plot_cmd = Command::new(
            &["plottp".to_string()],
            "Teleport to the plot grid example world",
        )
        .execute(TeleportWorld {
            world_name: PLOT_WORLD,
            pos: (16.5, 66.0, 16.5),
        });
        context.register_command(plot_cmd, "worldgen-plugin-example:plottp");

        let sky_cmd = Command::new(
            &["skytp".to_string()],
            "Teleport to the floating sky islands example world",
        )
        .execute(TeleportWorld {
            world_name: SKY_WORLD,
            pos: (0.5, 102.0, 0.5),
        });
        context.register_command(sky_cmd, "worldgen-plugin-example:skytp");

        let terra_cmd = Command::new(
            &["terratp".to_string()],
            "Teleport to the full-custom Terra-style overworld",
        )
        .execute(TeleportWorld {
            world_name: TERRA_WORLD,
            pos: (0.5, 130.0, 0.5),
        });
        context.register_command(terra_cmd, "worldgen-plugin-example:terratp");

        Ok(())
    }

    async fn on_unload(&self, _context: Context) -> Result<()> {
        Ok(())
    }
}

register_plugin!(WorldgenExamplePlugin);
