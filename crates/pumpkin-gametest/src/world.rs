use std::any::Any;

use async_trait::async_trait;
use pumpkin_data::{BlockDirection, BlockStateId, item::Item, item_stack::ItemStack};
use pumpkin_nbt::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_util::{GameMode, Hand, PermissionLvl};
use pumpkin_world::world::BlockFlags;
use serde_json::Value;

use crate::entity::GameTestEntity;
use crate::error::{GameTestError, GameTestResult};
use crate::model::GameTestRotation;

/// Controls a simulated player admitted to the server for a `GameTest`.
#[async_trait]
pub trait SimulatedPlayer: Send + Sync {
    fn entity_id(&self) -> i32;

    /// Controls whether `/list` includes this player.
    fn set_visible_in_list(&self, visible: bool);

    /// Controls whether this player appears in client player lists.
    fn set_visible_in_tab_list(&self, visible: bool);

    fn name(&self) -> &str;

    fn position(&self) -> Vector3<f64>;

    fn gamemode(&self) -> GameMode;

    /// The player's current experience level.
    fn experience_level(&self) -> i32;

    /// The player's progress towards the next experience level, from 0.0 to 1.0.
    fn experience_progress(&self) -> f32;

    /// The player's points towards the next experience level.
    fn experience_points(&self) -> i32;

    fn set_gamemode(&self, mode: GameMode) -> GameTestResult<()>;

    fn set_permission_level(&self, level: PermissionLvl) -> GameTestResult<()>;

    fn run_command(&self, command: &str) -> GameTestResult<()>;

    fn selected_hotbar_slot(&self) -> u8;

    fn set_selected_hotbar_slot(&self, slot: u8) -> GameTestResult<()>;

    fn held_item(&self, hand: Hand) -> ItemStack;

    fn set_held_item(&self, hand: Hand, stack: ItemStack) -> GameTestResult<()>;

    fn first_empty_inventory_slot(&self) -> Option<usize>;

    fn inventory_item(&self, slot: usize) -> GameTestResult<ItemStack>;

    fn inventory_count(&self, item: &Item) -> u32;

    fn interact_with(
        &self,
        entity: &std::sync::Arc<dyn GameTestEntity>,
        hand: Hand,
    ) -> GameTestResult<()>;

    /// Uses the center of the block's north face.
    fn use_block(&self, position: &BlockPos, hand: Hand) -> GameTestResult<()> {
        self.use_block_face(position, BlockDirection::North, hand)
    }

    /// Uses the center of the given block face.
    fn use_block_face(
        &self,
        position: &BlockPos,
        face: BlockDirection,
        hand: Hand,
    ) -> GameTestResult<()>;

    fn break_block(&self, position: &BlockPos) -> GameTestResult<bool>;

    fn set_sprinting(&self, sprinting: bool) -> GameTestResult<()>;

    fn is_sprinting(&self) -> bool;

    fn teleport_to(&self, position: Vector3<f64>) -> GameTestResult<()>;

    async fn move_to(&self, position: Vector3<f64>) -> GameTestResult<()>;

    async fn disconnect(&self) -> GameTestResult<()>;

    async fn look_at_entity(
        &self,
        entity: &std::sync::Arc<dyn GameTestEntity>,
    ) -> GameTestResult<()>;
}

#[async_trait]
pub trait GameTestWorld: Send + Sync {
    fn as_any(&self) -> &dyn Any;

    fn environment_world_key(&self) -> usize {
        std::ptr::from_ref(self).cast::<()>() as usize
    }

    fn activate_test_environment(
        &self,
        environment: &Value,
    ) -> GameTestResult<Box<dyn Any + Send>> {
        if environment.as_str() == Some("minecraft:default") {
            Ok(Box::new(()))
        } else {
            Err(GameTestError::World(
                "Test environments are not supported by this GameTestWorld".to_string(),
            ))
        }
    }

    fn teardown_test_environment(&self, _saved: Box<dyn Any + Send>) {}

    async fn block_state_id(&self, position: &BlockPos) -> BlockStateId;

    async fn set_block_state(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> GameTestResult<()>;

    async fn rotate_block_state(
        &self,
        block_state_id: BlockStateId,
        rotation: GameTestRotation,
    ) -> GameTestResult<BlockStateId>;

    async fn set_block_entity_nbt(
        &self,
        position: &BlockPos,
        nbt: &NbtCompound,
    ) -> GameTestResult<()>;

    async fn spawn_structure_entity(&self, _nbt: &NbtCompound) -> GameTestResult<()> {
        Err(GameTestError::World(
            "structure entity spawning is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn block_entity_nbt(&self, _position: &BlockPos) -> GameTestResult<Option<NbtCompound>> {
        Ok(None)
    }

    /// Removes all non-player entities intersecting the half-open world-space box
    /// `[min, max)`. Vanilla does this before every `GameTest` structure placement,
    /// and again around a successful structure, so reruns never inherit entities
    /// spawned by the previous attempt.
    async fn clear_non_player_entities(&self, min: &BlockPos, max: &BlockPos)
    -> GameTestResult<()>;

    /// Removes scheduled block ticks inside `[min, max)` after a structure has been
    /// replaced, matching vanilla `GameTest` placement cleanup.
    async fn clear_scheduled_block_ticks(
        &self,
        min: &BlockPos,
        max: &BlockPos,
    ) -> GameTestResult<()>;

    /// Removes queued block events inside `[min, max)` after structure replacement.
    async fn clear_block_events(&self, min: &BlockPos, max: &BlockPos) -> GameTestResult<()>;

    /// Returns whether every chunk intersecting the half-open structure box
    /// `[min, max)` is loaded and currently ticking.
    ///
    /// Vanilla `GameTestInfo` waits on this condition once after structure placement
    /// before advancing the setup/test clock. Non-server adapters can use the default
    /// because they do not have a separate chunk-ticking lifecycle.
    async fn test_area_loaded_and_ticking(&self, _min: &BlockPos, _max: &BlockPos) -> bool {
        true
    }

    async fn set_test_instance_running(&self, position: &BlockPos) -> GameTestResult<()>;

    async fn set_test_instance_size(
        &self,
        _position: &BlockPos,
        _size: [i32; 3],
    ) -> GameTestResult<()> {
        Ok(())
    }

    async fn set_test_instance_success(&self, position: &BlockPos) -> GameTestResult<()>;

    async fn set_test_instance_failure(
        &self,
        position: &BlockPos,
        message: &str,
        marker: Option<(BlockPos, String)>,
    ) -> GameTestResult<()>;

    async fn trigger_test_block(&self, position: &BlockPos) -> GameTestResult<()>;

    async fn reset_test_block(&self, position: &BlockPos) -> GameTestResult<()>;

    async fn test_block_triggered(&self, position: &BlockPos) -> GameTestResult<bool>;

    async fn test_block_message(&self, position: &BlockPos) -> GameTestResult<String>;

    async fn surface_height(&self, x: i32, z: i32) -> i32;

    async fn spawn_entity(
        &self,
        _entity_name: &str,
        _position: Vector3<f64>,
    ) -> GameTestResult<std::sync::Arc<dyn GameTestEntity>> {
        Err(GameTestError::World(
            "entity spawning is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn spawn_simulated_player(
        &self,
        _name: &str,
        _position: Vector3<f64>,
        _gamemode: GameMode,
    ) -> GameTestResult<std::sync::Arc<dyn SimulatedPlayer>> {
        Err(GameTestError::World(
            "Simulated players are not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn disconnect_simulated_players(&self) -> GameTestResult<()> {
        Ok(())
    }

    async fn simulated_player_position(&self, _name: &str) -> Option<Vector3<f64>> {
        None
    }

    async fn spawn_item(
        &self,
        _item_name: &str,
        _count: u8,
        _position: Vector3<f64>,
    ) -> GameTestResult<()> {
        Err(GameTestError::World(
            "item spawning is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn entity_count_in_box(
        &self,
        _entity_name: &str,
        _min: Vector3<f64>,
        _max: Vector3<f64>,
    ) -> GameTestResult<usize> {
        Ok(0)
    }

    async fn item_count_in_box(
        &self,
        _item_name: &str,
        _min: Vector3<f64>,
        _max: Vector3<f64>,
    ) -> GameTestResult<u32> {
        Ok(0)
    }

    async fn container_item_count(
        &self,
        _position: &BlockPos,
        _item_name: &str,
    ) -> GameTestResult<u32> {
        Ok(0)
    }

    async fn is_container_empty(&self, _position: &BlockPos) -> GameTestResult<bool> {
        Ok(true)
    }

    async fn set_container_item(
        &self,
        _position: &BlockPos,
        _slot: usize,
        _item_name: &str,
        _count: u8,
    ) -> GameTestResult<()> {
        Err(GameTestError::World(
            "container mutation is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn press_button(&self, _position: &BlockPos) -> GameTestResult<()> {
        Err(GameTestError::World(
            "press_button is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn pull_lever(&self, _position: &BlockPos) -> GameTestResult<()> {
        Err(GameTestError::World(
            "pull_lever is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn use_block(&self, _position: &BlockPos) -> GameTestResult<()> {
        Err(GameTestError::World(
            "use_block is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn random_tick(&self, _position: &BlockPos) -> GameTestResult<()> {
        Err(GameTestError::World(
            "random_tick is not supported by this GameTestWorld".to_string(),
        ))
    }

    async fn execute_command(
        &self,
        _position: Vector3<f64>,
        _command: &str,
    ) -> GameTestResult<u32> {
        Err(GameTestError::World(
            "execute_command is not supported by this GameTestWorld".to_string(),
        ))
    }

    /// Whether the world runs with the feature flag `flag`, e.g. `minecraft:minecart_improvements`.
    async fn is_feature_enabled(&self, _flag: &str) -> GameTestResult<bool> {
        Err(GameTestError::World(
            "is_feature_enabled is not supported by this GameTestWorld".to_string(),
        ))
    }
}
