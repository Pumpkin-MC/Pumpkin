use std::sync::{
    Mutex as StdMutex,
    atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering},
};

use pumpkin_data::{data_component_impl::CustomNameImpl, item_stack::ItemStack};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::{text::TextComponent, version::JavaMinecraftVersion};

use super::BlockEntity;

pub struct CommandBlockEntity {
    pub position: BlockPos,
    pub powered: AtomicBool,
    pub condition_met: AtomicBool,
    pub auto: AtomicBool,
    pub dirty: AtomicBool,
    pub command: StdMutex<String>,
    custom_name: StdMutex<Option<TextComponent>>,
    pub last_output: StdMutex<Option<TextComponent>>,
    pub update_last_execution: AtomicBool,
    pub last_execution: AtomicI64,
    pub track_output: AtomicBool,
    pub success_count: AtomicU32,
}

impl CommandBlockEntity {
    pub const ID: &'static str = "minecraft:command_block";
    pub const NO_LAST_EXECUTION: i64 = -1;

    #[must_use]
    pub const fn new(position: BlockPos, track_output: bool, is_chain: bool) -> Self {
        Self {
            position,
            powered: AtomicBool::new(false),
            condition_met: AtomicBool::new(false),
            auto: AtomicBool::new(is_chain),
            dirty: AtomicBool::new(false),
            command: StdMutex::new(String::new()),
            custom_name: StdMutex::new(None),
            last_output: StdMutex::new(None),
            update_last_execution: AtomicBool::new(true),
            last_execution: AtomicI64::new(Self::NO_LAST_EXECUTION),
            track_output: AtomicBool::new(track_output),
            success_count: AtomicU32::new(0),
        }
    }

    #[must_use]
    pub fn name(&self) -> TextComponent {
        self.get_custom_name()
            .unwrap_or_else(|| TextComponent::text("@"))
    }

    #[must_use]
    pub fn get_command(&self) -> String {
        self.command
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn write_command(&self, command: &str) {
        command.clone_into(
            &mut self
                .command
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    pub(crate) fn set_command(&self, command: &str) {
        self.write_command(command);
        self.reset_success();
    }

    pub fn reset_success(&self) {
        self.success_count.store(0, Ordering::Relaxed);
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_last_output(&self, output: Option<TextComponent>) {
        *self
            .last_output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = output;
    }

    #[must_use]
    pub fn get_last_output(&self) -> Option<TextComponent> {
        self.last_output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn load_additional(&self, nbt: &NbtCompound) {
        let flag = |key| nbt.get_numeric_byte(key).map(|value| value != 0);
        let track = flag("TrackOutput").unwrap_or(true);
        let update = flag("UpdateLastExecution").unwrap_or(true);
        let last_execution = if update {
            nbt.get_long("LastExecution")
                .or_else(|| {
                    nbt.get_numeric_double("LastExecution")
                        .map(|value| value.floor() as i64)
                })
                .unwrap_or(Self::NO_LAST_EXECUTION)
        } else {
            Self::NO_LAST_EXECUTION
        };
        self.condition_met
            .store(flag("conditionMet").unwrap_or(false), Ordering::Relaxed);
        self.powered
            .store(flag("powered").unwrap_or(false), Ordering::Relaxed);
        self.auto
            .store(flag("auto").unwrap_or(false), Ordering::Relaxed);
        self.write_command(nbt.get_string("Command").unwrap_or_default());
        *self
            .custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get("CustomName").map(TextComponent::from_nbt);
        self.track_output.store(track, Ordering::Relaxed);
        self.set_last_output(if track {
            nbt.get("LastOutput").map(TextComponent::from_nbt)
        } else {
            None
        });
        self.update_last_execution.store(update, Ordering::Relaxed);
        self.last_execution.store(last_execution, Ordering::Relaxed);
        self.success_count.store(
            nbt.get_numeric_int("SuccessCount")
                .unwrap_or(0)
                .cast_unsigned(),
            Ordering::Relaxed,
        );
    }

    pub fn on_updated(&self, world: &crate::world::World) {
        if let Some(entity) = world.get_live_block_entity(&self.position)
            && entity
                .as_any()
                .downcast_ref::<Self>()
                .is_some_and(|live| std::ptr::eq(live, self))
        {
            world.register_block_change(self.position, world.get_block_state_id(&self.position));
        }
    }
}

impl BlockEntity for CommandBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }
    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        let entity = Self::new(position, true, false);
        entity.load_additional(nbt);
        entity
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("auto", self.auto.load(Ordering::Relaxed));
        nbt.put_string("Command", self.get_command());
        nbt.put_bool("conditionMet", self.condition_met.load(Ordering::Relaxed));
        nbt.put_bool("powered", self.powered.load(Ordering::Relaxed));
        nbt.put_int(
            "SuccessCount",
            self.success_count.load(Ordering::Relaxed).cast_signed(),
        );
        if let Some(name) = self.get_custom_name() {
            nbt.put(
                "CustomName",
                name.to_nbt_tag_for_version(&JavaMinecraftVersion::V_26_4),
            );
        }
        let track = self.track_output.load(Ordering::Relaxed);
        nbt.put_bool("TrackOutput", track);
        if track && let Some(output) = self.get_last_output() {
            nbt.put(
                "LastOutput",
                output.to_nbt_tag_for_version(&JavaMinecraftVersion::V_26_4),
            );
        }
        let update = self.update_last_execution.load(Ordering::Relaxed);
        nbt.put_bool("UpdateLastExecution", update);
        let last = self.last_execution.load(Ordering::Relaxed);
        if update && last != Self::NO_LAST_EXECUTION {
            nbt.put_long("LastExecution", last);
        }
    }

    fn get_custom_name(&self) -> Option<TextComponent> {
        self.custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        let name = stack
            .get_data_component::<CustomNameImpl>()
            .map(|component| component.name.clone());
        *self
            .custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = name;
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        if let Some(name) = self.get_custom_name() {
            stack.set_data_component(CustomNameImpl { name });
        }
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        for key in ["CustomName", "conditionMet", "powered"] {
            nbt.child_tags.remove(key);
        }
    }

    fn bedrock_block_actor_data(
        &self,
        state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let conditional =
            pumpkin_data::block_properties::CommandBlockProperties::from_state_id(state_id)
                .conditional;
        let command = self.get_command();
        let last_output = self
            .get_last_output()
            .map(TextComponent::get_text)
            .unwrap_or_default();
        let name = self.get_custom_name().map(TextComponent::get_text);
        Some(build_command_block_actor(
            self.position,
            &command,
            name.as_deref(),
            self.auto.load(Ordering::Relaxed),
            self.condition_met.load(Ordering::Relaxed),
            conditional,
            self.powered.load(Ordering::Relaxed),
            self.success_count.load(Ordering::Relaxed),
            self.track_output.load(Ordering::Relaxed),
            &last_output,
        ))
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Builds the Bedrock block-actor NBT for command blocks.
#[expect(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
#[must_use]
pub fn build_command_block_actor(
    position: BlockPos,
    command: &str,
    custom_name: Option<&str>,
    auto: bool,
    condition_met: bool,
    conditional: bool,
    powered: bool,
    success_count: u32,
    track_output: bool,
    last_output: &str,
) -> NbtCompound {
    super::bedrock::BedrockBlockActorBuilder::new("CommandBlock", position)
        .movable(false)
        .custom_name(custom_name)
        .put_string("Command", command)
        .put_bool("auto", auto)
        .put_bool("conditionMet", condition_met)
        .put_bool("conditionalMode", conditional)
        .put_bool("powered", powered)
        .put_int("SuccessCount", success_count as i32)
        .put_bool("TrackOutput", track_output)
        .put_string("LastOutput", last_output)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_block_saved_output_and_execution_respect_flags() {
        let pos = BlockPos::new(1, 64, 1);
        let mut data = NbtCompound::new();
        data.put_int("auto", 1);
        data.put_string("CustomName", "Operator".into());
        data.put_string("LastOutput", "secret".into());
        data.put_long("LastExecution", i64::MAX);
        let entity = CommandBlockEntity::from_nbt(&data, pos);
        assert!(entity.auto.load(Ordering::Relaxed));
        assert!(entity.update_packet_nbt().is_none());
        let mut saved = NbtCompound::new();
        entity.write_nbt(&mut saved);
        let restored = CommandBlockEntity::from_nbt(&saved, pos);
        assert_eq!(restored.name().get_text(), "Operator");
        assert_eq!(
            restored
                .get_last_output()
                .map(TextComponent::get_text)
                .as_deref(),
            Some("secret")
        );
        assert_eq!(restored.last_execution.load(Ordering::Relaxed), i64::MAX);
        saved.put_bool("TrackOutput", false);
        saved.put_bool("UpdateLastExecution", false);
        let disabled = CommandBlockEntity::from_nbt(&saved, pos);
        assert!(disabled.get_last_output().is_none());
        assert_eq!(disabled.last_execution.load(Ordering::Relaxed), -1);
        let mut clean = NbtCompound::new();
        disabled.write_nbt(&mut clean);
        assert!(clean.get("LastOutput").is_none());
        assert!(clean.get("LastExecution").is_none());
    }

    #[test]
    fn command_block_actor_builder() {
        let pos = BlockPos::new(6, 64, 6);
        let nbt = build_command_block_actor(
            pos,
            "say hi",
            Some("Cmd"),
            true,
            true,
            false,
            false,
            1,
            true,
            "hi",
        );
        assert_eq!(nbt.get_string("id"), Some("CommandBlock"));
        assert_eq!(nbt.get_string("Command"), Some("say hi"));
        assert_eq!(nbt.get_string("CustomName"), Some("Cmd"));
        assert_eq!(nbt.get_bool("auto"), Some(true));
        assert_eq!(nbt.get_bool("conditionMet"), Some(true));
        assert_eq!(nbt.get_bool("conditionalMode"), Some(false));
        assert_eq!(nbt.get_bool("powered"), Some(false));
        assert_eq!(nbt.get_numeric_int("SuccessCount"), Some(1));
        assert_eq!(nbt.get_bool("isMovable"), Some(false));
    }
}
