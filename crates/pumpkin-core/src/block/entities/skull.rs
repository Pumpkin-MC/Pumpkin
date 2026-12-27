use super::BlockEntity;
use crate::world::World;
use pumpkin_data::data_component_impl::{
    CustomNameImpl, DataComponentImpl, NoteBlockSoundImpl, ProfileImpl,
};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct SkullData {
    profile: Option<ProfileImpl>,
    note_block_sound: Option<NoteBlockSoundImpl>,
    custom_name: Option<CustomNameImpl>,
}

pub struct SkullBlockEntity {
    pub position: BlockPos,
    data: Mutex<SkullData>,
}

impl SkullBlockEntity {
    pub(crate) const MODELED_FIELDS: [&'static str; 4] =
        ["profile", "custom_name", "CustomName", "note_block_sound"];
    pub const ID: &'static str = "minecraft:skull";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            data: Mutex::default(),
        }
    }

    #[must_use]
    pub fn note_block_sound(&self) -> Option<String> {
        self.data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_block_sound
            .as_ref()
            .map(|value| value.sound.clone())
    }
}

impl BlockEntity for SkullBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        let data = SkullData {
            profile: nbt.get("profile").and_then(ProfileImpl::read_data),
            note_block_sound: nbt
                .get("note_block_sound")
                .and_then(NoteBlockSoundImpl::read_data),
            custom_name: nbt
                .get("custom_name")
                .or_else(|| nbt.get("CustomName"))
                .and_then(TextComponent::try_from_nbt)
                .map(|name| CustomNameImpl { name }),
        };
        Self {
            position,
            data: Mutex::new(data),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(profile) = &data.profile {
            nbt.put("profile", profile.write_data());
        }
        if let Some(sound) = &data.note_block_sound {
            nbt.put("note_block_sound", sound.write_data());
        }
        if let Some(name) = &data.custom_name {
            nbt.put("custom_name", name.write_data());
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn get_custom_name(&self) -> Option<TextComponent> {
        self.data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .custom_name
            .as_ref()
            .map(|name| name.name.clone())
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(profile) = &data.profile {
            stack.set_data_component(profile.clone());
        }
        if let Some(sound) = &data.note_block_sound {
            stack.set_data_component(sound.clone());
        }
        if let Some(name) = &data.custom_name {
            stack.set_data_component(name.clone());
        }
    }

    fn is_loot_item(&self, block: &pumpkin_data::Block, stack: &ItemStack) -> bool {
        stack.item.id == block.item_id
    }

    fn collect_loot_components(&self, stack: &mut ItemStack, _tool: Option<&ItemStack>) {
        if stack.item == &Item::PLAYER_HEAD {
            self.collect_item_components(stack);
        } else if let Some(name) = self.get_custom_name() {
            stack.set_data_component(CustomNameImpl { name });
        }
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        for key in ["profile", "note_block_sound", "custom_name"] {
            nbt.child_tags.remove(key);
        }
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        *self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = SkullData {
            profile: stack.get_data_component::<ProfileImpl>().cloned(),
            note_block_sound: stack.get_data_component::<NoteBlockSoundImpl>().cloned(),
            custom_name: stack.get_data_component::<CustomNameImpl>().cloned(),
        };
    }

    fn set_changed(&self, world: &Arc<World>) {
        if let Some(entity) = world.get_block_entity(&self.position) {
            world.update_block_entity(&entity);
        }
    }

    fn bedrock_block_actor_data(
        &self,
        state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        use pumpkin_data::{
            Block, BlockState,
            block_properties::{
                BlockProperties, SkeletonSkullLikeProperties, SkeletonWallSkullLikeProperties,
            },
        };

        let (block, _) = BlockState::from_id_with_block(state_id);
        let skull_type: i8 = if block == &Block::WITHER_SKELETON_SKULL
            || block == &Block::WITHER_SKELETON_WALL_SKULL
        {
            1
        } else if block == &Block::ZOMBIE_HEAD || block == &Block::ZOMBIE_WALL_HEAD {
            2
        } else if block == &Block::PLAYER_HEAD || block == &Block::PLAYER_WALL_HEAD {
            3
        } else if block == &Block::CREEPER_HEAD || block == &Block::CREEPER_WALL_HEAD {
            4
        } else if block == &Block::DRAGON_HEAD || block == &Block::DRAGON_WALL_HEAD {
            5
        } else if block == &Block::PIGLIN_HEAD || block == &Block::PIGLIN_WALL_HEAD {
            6
        } else {
            0
        };

        let (rotation, powered) = if SkeletonWallSkullLikeProperties::handles_block_id(block.id) {
            let props = SkeletonWallSkullLikeProperties::from_state_id(state_id);
            (0.0, props.powered)
        } else if SkeletonSkullLikeProperties::handles_block_id(block.id) {
            let props = SkeletonSkullLikeProperties::from_state_id(state_id);
            (f32::from(props.rotation) * 22.5, props.powered)
        } else {
            (0.0, false)
        };

        Some(
            super::bedrock::BedrockBlockActorBuilder::new("Skull", self.position)
                .put_byte("SkullType", skull_type)
                .put_float("Rotation", rotation)
                .put_bool("DoingAnimation", powered)
                .put_int("MouthTickCount", 0)
                .finish(),
        )
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityBase, ai::test_support};
    use crate::test_support::TestServer;
    use pumpkin_data::{Block, dimension::Dimension};
    use pumpkin_protocol::java::server::play::SPickItemFromBlock;
    use pumpkin_util::{GameMode, PermissionLvl, math::vector3::Vector3};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    #[tokio::test]
    async fn player_wall_head_keeps_components_across_reload_pick_and_drop()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Skull")?;
        let pos = BlockPos::new(4, 64, 4);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        player.gamemode.store(GameMode::Creative);
        player.get_entity().set_pos(pos.add(0, 0, 2).to_f64());
        player.permission_lvl.store(PermissionLvl::Four);
        let support = pos.add(0, 0, -1);
        world.set_block_state(&support, Block::STONE.default_state.id, BlockFlags::empty());
        let mut stack = ItemStack::new(1, &Item::PLAYER_HEAD);
        stack.set_data_component(ProfileImpl {
            name: Some("Alex".into()),
            id: Some([1, -2, 3, -4]),
            model: Some("slim".into()),
            ..Default::default()
        });
        assert!(stack.get_hover_name().contains("Alex"));
        stack.set_data_component(NoteBlockSoundImpl {
            sound: "test:chime".into(),
        });
        stack.set_data_component(CustomNameImpl {
            name: TextComponent::text("Home").bold(),
        });
        assert_eq!(stack.translated_name(), TextComponent::text("Home").bold());
        let clicked = crate::block::BlockPlaceContext {
            clicked_pos: support,
            clicked_face: pumpkin_data::BlockDirection::South,
            cursor_pos: Vector3::new(0.5, 0.5, 1.0),
        };
        // Only the natural south-facing shape overlaps the player.
        let mut overridden = stack.clone();
        overridden.set_data_component(pumpkin_data::data_component_impl::BlockStateImpl {
            properties: vec![("facing".into(), "north".into())].into(),
        });
        player.get_entity().set_pos(pos.to_f64());
        let blocked = server.block_registry.place_block(
            &player,
            &Block::PLAYER_HEAD,
            &server,
            &clicked,
            &overridden,
        );
        assert!(matches!(blocked, Ok(None)));
        player.get_entity().set_pos(pos.add(0, 0, 2).to_f64());
        let placed = server.block_registry.place_block(
            &player,
            &Block::PLAYER_HEAD,
            &server,
            &clicked,
            &stack,
        );
        assert!(matches!(placed, Ok(Some(_))));
        assert_eq!(
            world.get_block_state_id(&pos).to_block(),
            &Block::PLAYER_WALL_HEAD
        );
        let skull = world.get_block_entity(&pos).ok_or("missing skull")?;
        let tag = skull.update_packet_nbt().ok_or("missing update")?;
        let loaded = Arc::new(SkullBlockEntity::from_nbt(&tag, pos));
        world.add_block_entity(loaded.clone());
        player
            .client
            .java()
            .ok_or("missing client")?
            .handle_pick_item_from_block(
                &player,
                &SPickItemFromBlock {
                    pos,
                    include_data: true,
                },
            );
        assert!(player.inventory().held_item().are_equal(&stack));
        let drops = world.get_block_drops(&pos, None, None);
        assert_eq!(drops.len(), 1);
        assert!(drops[0].are_equal(&stack));

        let mut mob = ItemStack::new(1, &Item::DRAGON_HEAD);
        loaded.collect_loot_components(&mut mob, None);
        assert_eq!(mob.get_custom_name(), stack.get_custom_name());
        assert!(mob.get_data_component::<ProfileImpl>().is_none());
        assert!(mob.get_data_component::<NoteBlockSoundImpl>().is_none());
        Ok(())
    }
}
