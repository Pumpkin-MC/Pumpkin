#![cfg(target_family = "wasm")]

use pumpkin_plugin_api_v0_2::{
    Context, Plugin, PluginMetadata, Result, Server,
    commands::CommandHandler,
    host::{
        command::{Command, CommandError, CommandSender, ConsumedArgs},
        permission::{Permission, PermissionDefault},
        server::{CustomBiomeConfig, Dimension},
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

        let sakura_biome_id = server.register_custom_biome(&CustomBiomeConfig {
            id: "worldgen_example:sakura_valley".to_string(),
            has_precipitation: true,
            temperature: 0.75,
            downfall: 0.8,
            sky_color: 0xC4B5FD,
            fog_color: Some(0xEDE9FE),
            water_color: 0x2DD4BF,
            water_fog_color: Some(0x0F766E),
            grass_color: Some(0x5CE67A),
            foliage_color: Some(0xFF99CC),
        })?;
        let autumn_biome_id = server.register_custom_biome(&CustomBiomeConfig {
            id: "worldgen_example:autumn_forest".to_string(),
            has_precipitation: true,
            temperature: 0.65,
            downfall: 0.55,
            sky_color: 0x93C5FD,
            fog_color: Some(0xFDE68A),
            water_color: 0x2563EB,
            water_fog_color: Some(0x1E3A8A),
            grass_color: Some(0xC89D3C),
            foliage_color: Some(0xD95D24),
        })?;
        let canyon_biome_id = server.register_custom_biome(&CustomBiomeConfig {
            id: "worldgen_example:red_canyon".to_string(),
            has_precipitation: false,
            temperature: 1.8,
            downfall: 0.0,
            sky_color: 0x6EB1FF,
            fog_color: Some(0xE8B490),
            water_color: 0x1FB6A6,
            water_fog_color: Some(0x0E5A52),
            grass_color: Some(0xB88B4A),
            foliage_color: Some(0x9E814D),
        })?;
        let alpine_biome_id = server.register_custom_biome(&CustomBiomeConfig {
            id: "worldgen_example:snowy_alpine".to_string(),
            has_precipitation: true,
            temperature: -0.5,
            downfall: 0.9,
            sky_color: 0x5B8DEF,
            fog_color: Some(0xD8ECFF),
            water_color: 0x1E5AA8,
            water_fog_color: Some(0x0B2545),
            grass_color: Some(0x76B39D),
            foliage_color: Some(0x4F8A6E),
        })?;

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
                vec![
                    3,
                    sakura_biome_id,
                    autumn_biome_id,
                    canyon_biome_id,
                    alpine_biome_id,
                ],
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
