use crate::HostResult;
use crate::common::{BlockPos, GameMode, Position};
use pumpkin_core::world::World;
use pumpkin_macros::api;
use ref_cast::RefCast;
use std::sync::Arc;

#[api(resource = "gametest")]
pub type Dimension = Arc<World>;

pub struct SimulatedPlayerHandle;

#[api(resource = "gametest")]
pub type SimulatedPlayer = SimulatedPlayerHandle;

pub struct RegistrationBuilderState;

#[api(resource = "gametest")]
pub type RegistrationBuilder = RegistrationBuilderState;

/// One-to-one structural mapping of @minecraft/server.Vector2.
#[api]
#[derive(Clone, Copy)]
pub struct Vector2 {
    pub x: f64,
    pub y: f64,
}

/// One-to-one structural mapping of @minecraft/server.Vector3.
#[api]
#[derive(Clone, Copy)]
pub struct Vector3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// @minecraft/server.ItemType.
#[api]
#[derive(Clone)]
pub struct ItemType {
    pub id: String,
}

/// @minecraft/server.DimensionType.
#[api]
#[derive(Clone)]
pub struct DimensionType {
    pub type_id: String,
}

/// @minecraft/server.FluidType.
#[api]
#[derive(Clone, Copy)]
pub enum FluidType {
    Lava,
    Potion,
    PowderSnow,
    Water,
}

/// @minecraft/server.DimensionLocation.
#[api]
pub struct DimensionLocation {
    pub dimension: Dimension,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// TypeScript union: `ItemType | string`.
#[api]
#[derive(Clone)]
pub enum ItemTypeOrId {
    ItemType(ItemType),
    Id(String),
}

/// TypeScript union: `DimensionType | string`.
#[api]
#[derive(Clone)]
pub enum DimensionTypeOrId {
    DimensionType(DimensionType),
    Id(String),
}

#[api]
#[derive(Clone, Copy)]
pub struct VoidCallbackId {
    pub id: u32,
}

#[api]
#[derive(Clone, Copy)]
pub struct TestCallbackId {
    pub id: u32,
}

#[api]
#[derive(Clone, Copy)]
pub struct AsyncTestCallbackId {
    pub id: u32,
}

#[api]
#[derive(Clone, Copy)]
pub struct BlockPredicateCallbackId {
    pub id: u32,
}

#[api]
#[derive(Clone, Copy)]
pub struct EntityPredicateCallbackId {
    pub id: u32,
}

#[api]
#[derive(Clone, Copy)]
pub enum LookDuration {
    Continuous,
    Instant,
    UntilMove,
}

#[api]
#[derive(Clone, Copy)]
pub struct MoveToOptions {
    pub face_target: Option<bool>,
    pub speed: Option<f64>,
}

/// @minecraft/server-gametest.FenceConnectivity.
#[api(flags)]
#[derive(Clone, Copy)]
pub struct FenceConnectivity {
    pub east: bool,
    pub north: bool,
    pub south: bool,
    pub west: bool,
}

/// @minecraft/server-gametest.NavigationResult.
#[api]
#[derive(Clone)]
pub struct NavigationResult {
    pub is_full_path: bool,
    pub path: Vec<Position>,
}

/// @minecraft/server-gametest.SculkSpreader.
pub struct SculkSpreader;

#[api(resource = "sculk-spreader")]
impl SculkSpreader {
    pub const fn get_max_charge(&self) -> HostResult<u32> {
        Err("gametest.sculk-spreader.get-max-charge not implemented")
    }

    pub fn add_cursors_with_offset(&self, offset: Vector3, charge: u32) -> Result<(), String> {
        let _ = (offset, charge);
        Err("gametest.sculk-spreader.add-cursors-with-offset not implemented".to_string())
    }

    pub fn get_cursor_position(&self, index: u32) -> Result<BlockPos, String> {
        let _ = index;
        Err("gametest.sculk-spreader.get-cursor-position not implemented".to_string())
    }

    pub const fn get_number_of_cursors(&self) -> HostResult<u32> {
        Err("gametest.sculk-spreader.get-number-of-cursors not implemented")
    }

    pub const fn get_total_charge(&self) -> HostResult<u32> {
        Err("gametest.sculk-spreader.get-total-charge not implemented")
    }
}

/// @minecraft/server-gametest.RegistrationBuilder.
#[repr(transparent)]
#[derive(RefCast)]
pub struct RegistrationBuilderView(pub RegistrationBuilder);

impl<'a> From<&'a RegistrationBuilder> for &'a RegistrationBuilderView {
    fn from(value: &'a RegistrationBuilder) -> Self {
        RegistrationBuilderView::ref_cast(value)
    }
}

#[api(resource = "registration-builder", mapped)]
impl RegistrationBuilderView {
    pub fn batch(&self, batch_name: &str) -> Result<(), String> {
        let _ = batch_name;
        Err("gametest.registration-builder.batch not implemented".to_string())
    }

    pub fn max_attempts(&self, attempt_count: u32) -> Result<(), String> {
        let _ = attempt_count;
        Err("gametest.registration-builder.max-attempts not implemented".to_string())
    }

    pub fn max_ticks(&self, tick_count: u32) -> Result<(), String> {
        let _ = tick_count;
        Err("gametest.registration-builder.max-ticks not implemented".to_string())
    }

    pub fn padding(&self, padding_blocks: u32) -> Result<(), String> {
        let _ = padding_blocks;
        Err("gametest.registration-builder.padding not implemented".to_string())
    }

    pub fn required(&self, is_required: bool) -> Result<(), String> {
        let _ = is_required;
        Err("gametest.registration-builder.required not implemented".to_string())
    }

    pub fn required_successful_attempts(&self, attempt_count: u32) -> Result<(), String> {
        let _ = attempt_count;
        Err(
            "gametest.registration-builder.required-successful-attempts not implemented"
                .to_string(),
        )
    }

    pub fn rotate_test(&self, rotate: bool) -> Result<(), String> {
        let _ = rotate;
        Err("gametest.registration-builder.rotate-test not implemented".to_string())
    }

    pub fn setup_ticks(&self, tick_count: u32) -> Result<(), String> {
        let _ = tick_count;
        Err("gametest.registration-builder.setup-ticks not implemented".to_string())
    }

    pub fn structure_location(
        &self,
        structure_location: BlockPos,
        structure_dimension: Option<DimensionTypeOrId>,
    ) -> Result<(), String> {
        let _ = (structure_location, structure_dimension);
        Err("gametest.registration-builder.structure-location not implemented".to_string())
    }

    pub fn structure_name(&self, structure_name: &str) -> Result<(), String> {
        let _ = structure_name;
        Err("gametest.registration-builder.structure-name not implemented".to_string())
    }

    /// Suite tags: "suite:all", "suite:debug", "suite:default", "suite:disabled", "suite:nextupdate".
    pub fn tag(&self, tag: &str) -> Result<(), String> {
        let _ = tag;
        Err("gametest.registration-builder.tag not implemented".to_string())
    }
}

/// @minecraft/server-gametest.GameTestSequence.
pub struct GameTestSequence;

#[api(resource = "game-test-sequence")]
impl GameTestSequence {
    pub fn then_execute(&self, callback: VoidCallbackId) -> Result<(), String> {
        let _ = callback;
        Err("gametest.game-test-sequence.then-execute not implemented".to_string())
    }

    pub fn then_execute_after(
        &self,
        delay_ticks: u32,
        callback: VoidCallbackId,
    ) -> Result<(), String> {
        let _ = (delay_ticks, callback);
        Err("gametest.game-test-sequence.then-execute-after not implemented".to_string())
    }

    pub fn then_execute_for(
        &self,
        tick_count: u32,
        callback: VoidCallbackId,
    ) -> Result<(), String> {
        let _ = (tick_count, callback);
        Err("gametest.game-test-sequence.then-execute-for not implemented".to_string())
    }

    pub fn then_fail(&self, error_message: &str) -> Result<(), String> {
        let _ = error_message;
        Err("gametest.game-test-sequence.then-fail not implemented".to_string())
    }

    pub fn then_idle(&self, delay_ticks: u32) -> Result<(), String> {
        let _ = delay_ticks;
        Err("gametest.game-test-sequence.then-idle not implemented".to_string())
    }

    pub fn then_succeed(&self) -> Result<(), String> {
        Err("gametest.game-test-sequence.then-succeed not implemented".to_string())
    }

    pub fn then_wait(&self, callback: VoidCallbackId) -> Result<(), String> {
        let _ = callback;
        Err("gametest.game-test-sequence.then-wait not implemented".to_string())
    }

    pub fn then_wait_after(
        &self,
        delay_ticks: u32,
        callback: VoidCallbackId,
    ) -> Result<(), String> {
        let _ = (delay_ticks, callback);
        Err("gametest.game-test-sequence.then-wait-after not implemented".to_string())
    }
}

#[api]
pub fn register(
    test_class_name: &str,
    test_name: &str,
    test_function: TestCallbackId,
) -> Result<RegistrationBuilder, String> {
    let _ = (test_class_name, test_name, test_function);
    Err("gametest.register not implemented".to_string())
}

#[api]
pub fn register_async(
    test_class_name: &str,
    test_name: &str,
    test_function: AsyncTestCallbackId,
) -> Result<RegistrationBuilder, String> {
    let _ = (test_class_name, test_name, test_function);
    Err("gametest.register-async not implemented".to_string())
}

#[api]
pub fn set_after_batch_callback(
    batch_name: &str,
    batch_callback: VoidCallbackId,
) -> Result<(), String> {
    let _ = (batch_name, batch_callback);
    Err("gametest.set-after-batch-callback not implemented".to_string())
}

#[api]
pub fn set_before_batch_callback(
    batch_name: &str,
    batch_callback: VoidCallbackId,
) -> Result<(), String> {
    let _ = (batch_name, batch_callback);
    Err("gametest.set-before-batch-callback not implemented".to_string())
}

#[api]
pub fn spawn_simulated_player(
    location: DimensionLocation,
    name: &str,
    game_mode: GameMode,
) -> Result<SimulatedPlayer, String> {
    let _ = (location, name, game_mode);
    Err("gametest.spawn-simulated-player not implemented".to_string())
}
