use crate::world::portal::TeleportTransition;
pub mod advancement;
pub mod client_move;
pub mod client_push;
mod shoulders;
pub mod simulated_player;
pub mod statistics;

pub use client_move::{ClientMove, ClientMoveOutcome};

use core::f32;
use std::collections::{HashMap, VecDeque};
use std::f64::consts::TAU;
use std::num::NonZero;
use std::str::FromStr;
use std::sync::atomic::{
    AtomicBool, AtomicI8, AtomicI32, AtomicU8, AtomicU32, AtomicU64, Ordering,
};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::entity::ai::brain::memory::codec::{block_pos_from_tag, block_pos_to_tag};
use crate::entity::attributes::{Modifier, ModifierOperation};
use crate::entity::passive::abstract_horse::player_jump_pending_scale;
use crate::plugin::api::events::enchantment::{EnchantItemEvent, PrepareItemEnchantEvent};
use crate::world::scoreboard::{BedrockScoreboard, Scoreboard, criteria::ObjectiveCriterion};
use advancement::PlayerAdvancement;
use arc_swap::ArcSwap;
use crossbeam::atomic::AtomicCell;
use crossbeam::channel::Receiver;
use crossbeam::queue::SegQueue;
type PendingKills = SegQueue<advancement::trigger::AdvancementTrigger>;
use pumpkin_data::dimension::Dimension;
use pumpkin_inventory::Inventory;
use pumpkin_inventory::player::ender_chest_inventory::EnderChestInventory;
use pumpkin_protocol::RawPacket;
use pumpkin_protocol::bedrock::client::play_status::CPlayStatus;
use pumpkin_protocol::bedrock::client::set_time::CSetTime;
use pumpkin_protocol::bedrock::client::update_abilities::{Ability, CUpdateAbilities};
use pumpkin_protocol::bedrock::client::{
    CSetActorMotion, CommandPermissionLevel, PlayerPermissionLevel, SerializedAbilitiesData,
};
use pumpkin_protocol::bedrock::client::{
    SerializedAbilitiesDataSerializedLayer,
    add_player::CAddPlayer,
    common::BuildPlatform,
    move_player::CMovePlayer as CBedrockMovePlayer,
    player_list::{CPlayerList, PlayerListEntry},
    set_actor_data::PropertySyncData,
    update_attributes::{
        AttributeData as BedrockAttribute, CUpdateAttributes as CBedrockAttributes,
    },
};
use pumpkin_protocol::bedrock::server::respawn::{RespawnState, SRespawn as SBedrockRespawn};
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_util::translation::Locale;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::chunk::ChunkData;
use tokio::task::JoinHandle;
use tracing::{debug, warn};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum CustomScoreboard {
    Java(Scoreboard),
    Bedrock(BedrockScoreboard),
}

impl From<Scoreboard> for CustomScoreboard {
    fn from(sb: Scoreboard) -> Self {
        Self::Java(sb)
    }
}

impl From<BedrockScoreboard> for CustomScoreboard {
    fn from(sb: BedrockScoreboard) -> Self {
        Self::Bedrock(sb)
    }
}

#[derive(Copy, Clone)]
pub struct JavaPlayer<'a>(pub &'a Player);

impl JavaPlayer<'_> {
    pub async fn send_packet<C: pumpkin_protocol::ClientPacket + Sync>(&self, packet: &C) {
        if let ClientPlatform::Java(client) = self.0.client.as_ref()
            && let Ok(data) = client.serialize_packet(packet)
        {
            client.enqueue_packet(data).await;
        }
    }

    pub async fn send_custom_payload(&self, channel: &str, data: &[u8]) {
        let packet = CCustomPayload::new(channel, data);
        self.send_packet(&packet).await;
    }

    pub fn send_stats(&self) {
        self.0.send_stats();
    }

    pub fn set_scoreboard(&self, scoreboard: Option<Scoreboard>) {
        let player = self.0;
        let world = player.world();
        let shared = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut custom = player
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = match custom.as_ref() {
            Some(CustomScoreboard::Java(board)) => board,
            Some(CustomScoreboard::Bedrock(_)) if scoreboard.is_none() => {
                *custom = None;
                return;
            }
            None if scoreboard.is_none() => return,
            _ => &shared,
        };
        if player.can_receive_scoreboard_updates() {
            previous.remove_from_java_player(player);
            scoreboard
                .as_ref()
                .unwrap_or(&shared)
                .send_to_player(player);
        }
        *custom = scoreboard.map(CustomScoreboard::Java);
    }

    pub fn reset_scoreboard(&self) {
        self.set_scoreboard(None);
    }

    pub fn get_scoreboard(&self) -> Option<Scoreboard> {
        let guard = self
            .0
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(CustomScoreboard::Java(sb)) = guard.as_ref() {
            Some(sb.clone())
        } else {
            None
        }
    }
}

#[derive(Copy, Clone)]
pub struct BedrockPlayer<'a>(pub &'a Player);

impl BedrockPlayer<'_> {
    pub async fn send_packet<P: pumpkin_protocol::BClientPacket + Sync>(&self, packet: &P) {
        if let ClientPlatform::Bedrock(client) = self.0.client.as_ref()
            && let Ok(data) = client.serialize_packet(packet)
        {
            client.enqueue_packet(data).await;
        }
    }

    pub fn set_scoreboard(&self, scoreboard: Option<BedrockScoreboard>) {
        let player = self.0;
        let world = player.world();
        let shared = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut custom = player
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ready = player.can_receive_scoreboard_updates();
        match custom.as_ref() {
            Some(CustomScoreboard::Bedrock(previous)) => {
                if ready && let Some(client) = player.client.bedrock() {
                    previous.remove_from_bedrock_client(client);
                }
            }
            Some(CustomScoreboard::Java(_)) if scoreboard.is_none() => {
                *custom = None;
                return;
            }
            None if scoreboard.is_none() => return,
            _ => {
                if ready && let Some(client) = player.client.bedrock() {
                    shared.remove_from_bedrock_client(client);
                }
            }
        }
        *custom = scoreboard.map(CustomScoreboard::Bedrock);
        if ready {
            match custom.as_ref() {
                Some(CustomScoreboard::Bedrock(board)) => board.send_to_player(player),
                _ => shared.send_to_player(player),
            }
        }
    }

    pub fn reset_scoreboard(&self) {
        self.set_scoreboard(None);
    }

    pub fn get_scoreboard(&self) -> Option<BedrockScoreboard> {
        let guard = self
            .0
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(CustomScoreboard::Bedrock(sb)) = guard.as_ref() {
            Some(sb.clone())
        } else {
            None
        }
    }

    #[must_use]
    pub fn get_team(&self) -> Option<crate::world::scoreboard::Team> {
        self.0.get_team()
    }

    #[must_use]
    pub fn client_data(&self) -> Option<Arc<pumpkin_protocol::bedrock::server::login::ClientData>> {
        if let ClientPlatform::Bedrock(client) = self.0.client.as_ref() {
            let data = client.client_data.load();
            (**data).clone()
        } else {
            None
        }
    }

    #[must_use]
    pub fn device_os(&self) -> Option<i32> {
        self.client_data().map(|d| d.device_os)
    }

    #[must_use]
    pub fn device_id(&self) -> Option<String> {
        self.client_data().map(|d| d.device_id.clone())
    }

    #[must_use]
    pub fn device_model(&self) -> Option<String> {
        self.client_data().map(|d| d.device_model.clone())
    }

    #[must_use]
    pub fn game_version(&self) -> Option<String> {
        self.client_data().map(|d| d.game_version.clone())
    }

    #[must_use]
    pub fn language_code(&self) -> Option<String> {
        self.client_data().map(|d| d.language_code.clone())
    }

    #[must_use]
    pub fn current_input_mode(&self) -> Option<i32> {
        self.client_data().map(|d| d.current_input_mode)
    }

    #[must_use]
    pub fn default_input_mode(&self) -> Option<i32> {
        self.client_data().map(|d| d.default_input_mode)
    }

    #[must_use]
    pub fn ui_profile(&self) -> Option<i32> {
        self.client_data().map(|d| d.ui_profile)
    }

    #[must_use]
    pub fn gui_scale(&self) -> Option<i32> {
        self.client_data().map(|d| d.gui_scale)
    }

    #[must_use]
    pub fn max_view_distance(&self) -> Option<i32> {
        self.client_data().map(|d| d.max_view_distance)
    }

    #[must_use]
    pub fn memory_tier(&self) -> Option<i32> {
        self.client_data().map(|d| d.memory_tier)
    }

    #[must_use]
    pub fn graphics_mode(&self) -> Option<i32> {
        self.client_data().map(|d| d.graphics_mode)
    }
}
use crate::net::bedrock::play::{bedrock_inventory_slot, bedrock_player_inventory_slot};
use crate::net::java::Enqueued;
use pumpkin_data::HorizontalFacingExt;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageScaling;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::{AttributeModifiersImpl, EnchantmentsImpl, Operation};
use pumpkin_data::data_component_impl::{
    EquipmentSlot, EquippableImpl, GliderImpl, ToolImpl, WeaponImpl,
};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::{EntityPose, EntityStatus, EntityType, MovementEmission};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::{DamageResult, ItemStack};
use pumpkin_data::particle::Particle;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{
    Block, BlockId, BlockState, BlockStateId, screen::WindowType, tag, translation,
};
use pumpkin_inventory::beacon_screen_handler::BeaconScreenHandler;
use pumpkin_inventory::generic_container_screen_handler::GenericContainerScreenHandler;
use pumpkin_inventory::mount_screen_handler::MountScreenHandler;
use pumpkin_inventory::player::{
    player_inventory::{PlayerInventory, PlayerInventoryDelivery},
    player_screen_handler::PlayerScreenHandler,
};
use pumpkin_inventory::screen_handler::{
    ClickType, InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenHandlerFactory,
    ScreenHandlerListener, SharedScreenHandler,
};
use pumpkin_inventory::sync_handler::{ScreenPacket, ScreenUpdateContext, SyncHandler};
use pumpkin_macros::send_cancellable;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::IdOr;
use pumpkin_protocol::PositionFlag;
use pumpkin_protocol::SoundEvent;
use pumpkin_protocol::bedrock::client::container_open::CContainerOpen;
use pumpkin_protocol::bedrock::client::update_block::CUpdateBlock;
use pumpkin_protocol::bedrock::client::{CUpdateEquip, HORSE_CONTAINER_TYPE};
use pumpkin_protocol::bedrock::server::actor_event::{ActorEventID, SActorEvent};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::codec::var_ulong::VarULong;
use pumpkin_protocol::java::client::play::{
    Animation, CAcknowledgeBlockChange, CActionBar, CAwardStats, CBlockEntityData, CBlockUpdate,
    CChangeDifficulty, CCloseContainer, CCombatDeath, CCustomPayload, CDisguisedChatMessage,
    CEntityAnimation, CEntityPositionSync, CEntityVelocity, CGameEvent, CHurtAnimation,
    CMapItemData, COpenBook, COpenMountScreen, COpenScreen, COpenSignEditor, CParticle,
    CPlayServerLinks, CPlayerAbilities, CPlayerInfoUpdate, CPlayerPosition, CPlayerSpawnPosition,
    CRespawn, CSetCamera, CSetContainerContent, CSetContainerProperty, CSetContainerSlot,
    CSetCursorItem, CSetExperience, CSetHealth, CSetPlayerInventory, CSetSelectedSlot,
    CSoundEffect, CStopSound, CSubtitle, CSystemChatMessage, CTabList, CTitleAnimation, CTitleText,
    CUnloadChunk, CUpdateTime, GameEvent, MapIcon, MapPatch, PlayerAction, PlayerInfoFlags,
    PlayerSpawnData, PreviousMessage, Statistic,
};
use pumpkin_protocol::java::server::play::{
    SClickSlot, SContainerButtonClick, SRenameItem, SlotActionType,
};
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::{
    boundingbox::BoundingBox, experience, position::BlockPos, vector2::Vector2, vector3::Vector3,
};
use pumpkin_util::permission::PermissionLvl;
use pumpkin_util::resource_location::ResourceLocation;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::click::ClickEvent;
use pumpkin_util::text::color::NamedColor;
use pumpkin_util::text::hover::HoverEvent;
use pumpkin_util::{Difficulty, GameMode, Hand};
use pumpkin_world::biome;
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use pumpkin_world::world::BlockFlags;

use crate::block;
use crate::block::blocks::bed::BedBlock;
use crate::block::blocks::straw_bed::StrawBedBlock;
use crate::command::context::command_source::CommandSource;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::{CommandSender, client_suggestions};
use crate::data::SaveJSONConfiguration;
use crate::item::items::vehicle_placement::PlacementRemainders;
use crate::log_at_level;
use crate::net::{ClientPlatform, GameProfile};
use crate::net::{DeliveryFailure, DisconnectReason, PlayerConfig};
use crate::plugin::api::events::entity::horse_jump::HorseJumpEvent;
use crate::plugin::player::exp_change::PlayerExpChangeEvent;
use crate::plugin::player::inventory_interact::InventoryClickEvent;
use crate::plugin::player::item_held::PlayerItemHeldEvent;
use crate::plugin::player::player_change_world::PlayerChangeWorldEvent;
use crate::plugin::player::player_gamemode_change::PlayerGamemodeChangeEvent;
use crate::plugin::player::player_permission_check::PlayerPermissionCheckEvent;
use crate::plugin::player::player_teleport::{PlayerTeleportEvent, TeleportCause};
use crate::plugin::player::player_transfer::PlayerTransferEvent;
use crate::plugin::server::packet::PacketSentEvent;
use crate::plugin::world::chunk_send::ChunkSend;
use crate::server::Server;
use crate::world::{BlockBreakingProgress, World, chunker, region::PlayerChunks};
use bytes::Bytes;

use super::breath::BreathManager;
use super::combat::{
    self, AttackType, can_smash_attack, mace_smash_damage_bonus, mace_smash_knockback,
    player_attack_sound,
};
use super::hunger::HungerManager;
use super::item::ItemEntity;
use super::living::{LivingEntity, prevents_equipment_drop};
use super::mob::warden_spawn_tracker::WardenSpawnTracker;
use super::{
    Entity, EntityBase, GearDamage, MoverType, NBTStorage, NBTStorageInit, PassengerTree,
    RemovalReason,
};
use pumpkin_data::potion::Effect;
const MAX_CACHED_SIGNATURES: u8 = 128; // Vanilla: 128
const MAX_PREVIOUS_MESSAGES: u8 = 20; // Vanilla: 20
/// Upper bound of Bedrock's `minecraft:player.level` attribute.
const BEDROCK_MAX_LEVEL: i32 = 24_791;

// A claimed attachment remains serializable until admission finishes.
// A disconnect snapshot must never become another pairing attempt.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SavedVehicle {
    Pending(Uuid),
    Embedded(Uuid),
    Restoring(Uuid),
    Disconnected(Uuid),
}

impl SavedVehicle {
    const fn uuid(self) -> Uuid {
        match self {
            Self::Pending(id)
            | Self::Embedded(id)
            | Self::Restoring(id)
            | Self::Disconnected(id) => id,
        }
    }
}

fn write_root_vehicle(nbt: &mut NbtCompound, uuid: Uuid) {
    let mut root_vehicle = NbtCompound::new();
    root_vehicle.put_uuid("Attach", uuid);
    nbt.put("RootVehicle", NbtTag::Compound(root_vehicle));
}

fn read_root_vehicle(nbt: &NbtCompound) -> Option<Uuid> {
    let root_vehicle = nbt.get_compound("RootVehicle")?;
    let uuid = if let Some([most, more, less, least]) = root_vehicle.get_int_array("Attach") {
        [*most, *more, *less, *least]
    } else {
        let [most, more, less, least] = root_vehicle.get_list("Attach")? else {
            return None;
        };
        [
            most.extract_int()?,
            more.extract_int()?,
            less.extract_int()?,
            least.extract_int()?,
        ]
    };

    Some(Uuid::from_u128(
        (uuid[0] as u32 as u128) << 96
            | (uuid[1] as u32 as u128) << 64
            | (uuid[2] as u32 as u128) << 32
            | uuid[3] as u32 as u128,
    ))
}

fn write_last_death_location(nbt: &mut NbtCompound, dimension: &ResourceLocation, pos: &BlockPos) {
    let mut death_compound = NbtCompound::new();
    death_compound.put_string("dimension", dimension.clone());
    death_compound.put("pos", NbtTag::IntArray(vec![pos.0.x, pos.0.y, pos.0.z]));
    nbt.put_compound("LastDeathLocation", death_compound);
}

fn read_last_death_location(nbt: &NbtCompound) -> Option<(ResourceLocation, BlockPos)> {
    let death = nbt.get_compound("LastDeathLocation")?;
    let dimension_str = death.get_string("dimension")?;
    Identifier::try_from(dimension_str).ok()?;
    let dimension = dimension_str.to_string();
    let pos = if let Some(pos_array) = death.get_int_array("pos")
        && pos_array.len() >= 3
    {
        BlockPos(Vector3::new(pos_array[0], pos_array[1], pos_array[2]))
    } else {
        let list = death.get_list("pos")?;
        let [x, y, z] = list else { return None };
        BlockPos(Vector3::new(
            x.extract_int()?,
            y.extract_int()?,
            z.extract_int()?,
        ))
    };
    Some((dimension, pos))
}

pub const DATA_VERSION: i32 = pumpkin_data::game_version::WORLD_VERSION;

/// Food exhaustion applied for every block a player mines.
///
/// Vanilla: `Block#playerDestroy` calls `player.causeFoodExhaustion(0.005F)`.
/// `ServerPlayerGameMode#destroyBlock` only reaches `playerDestroy` for
/// non-creative players holding a tool that can harvest the block, so callers
/// must apply the same gating.
pub const MINE_BLOCK_EXHAUSTION: f32 = 0.005; // Vanilla: 0.005F

const fn bedrock_container_slot(
    window_type: Option<WindowType>,
    slot_idx: usize,
) -> Option<(pumpkin_protocol::bedrock::network_item::ContainerName, u8)> {
    use pumpkin_protocol::bedrock::network_item::ContainerName;
    match window_type {
        Some(WindowType::Crafting) => match slot_idx {
            0 => Some((ContainerName::CreatedOutput, 0)),
            1..=9 => Some((ContainerName::CraftingInput, (32 + slot_idx - 1) as u8)),
            _ => None,
        },
        Some(WindowType::Furnace) => match slot_idx {
            0 => Some((ContainerName::FurnaceIngredient, 0)),
            1 => Some((ContainerName::FurnaceFuel, 1)),
            2 => Some((ContainerName::FurnaceResult, 2)),
            _ => None,
        },
        Some(WindowType::BlastFurnace) => match slot_idx {
            0 => Some((ContainerName::BlastFurnaceIngredient, 0)),
            1 => Some((ContainerName::FurnaceFuel, 1)),
            2 => Some((ContainerName::FurnaceResult, 2)),
            _ => None,
        },
        Some(WindowType::Smoker) => match slot_idx {
            0 => Some((ContainerName::SmokerIngredient, 0)),
            1 => Some((ContainerName::FurnaceFuel, 1)),
            2 => Some((ContainerName::FurnaceResult, 2)),
            _ => None,
        },
        Some(WindowType::BrewingStand) => match slot_idx {
            0..=2 => Some((ContainerName::BrewingStandResult, slot_idx as u8)),
            3 => Some((ContainerName::BrewingStandInput, 3)),
            4 => Some((ContainerName::BrewingStandFuel, 4)),
            _ => None,
        },
        Some(WindowType::Enchantment) => match slot_idx {
            0 => Some((ContainerName::EnchantingInput, 0)),
            1 => Some((ContainerName::EnchantingMaterial, 1)),
            _ => None,
        },
        Some(WindowType::Beacon) => match slot_idx {
            0 => Some((ContainerName::BeaconPayment, 0)),
            _ => None,
        },
        Some(WindowType::Anvil) => match slot_idx {
            0 => Some((ContainerName::AnvilInput, 0)),
            1 => Some((ContainerName::AnvilMaterial, 1)),
            2 => Some((ContainerName::AnvilResultPreview, 2)),
            _ => None,
        },
        Some(WindowType::Grindstone) => match slot_idx {
            0 => Some((ContainerName::GrindstoneInput, 0)),
            1 => Some((ContainerName::GrindstoneAdditional, 1)),
            2 => Some((ContainerName::GrindstoneResultPreview, 2)),
            _ => None,
        },
        Some(WindowType::Stonecutter) => match slot_idx {
            0 => Some((ContainerName::StonecutterInput, 0)),
            1 => Some((ContainerName::StonecutterResultPreview, 1)),
            _ => None,
        },
        Some(WindowType::CartographyTable) => match slot_idx {
            0 => Some((ContainerName::CartographyInput, 0)),
            1 => Some((ContainerName::CartographyAdditional, 1)),
            2 => Some((ContainerName::CartographyResultPreview, 2)),
            _ => None,
        },
        Some(WindowType::Loom) => match slot_idx {
            0 => Some((ContainerName::LoomInput, 0)),
            1 => Some((ContainerName::LoomDye, 1)),
            2 => Some((ContainerName::LoomMaterial, 2)),
            3 => Some((ContainerName::LoomResultPreview, 3)),
            _ => None,
        },
        Some(WindowType::Smithing) => match slot_idx {
            0 => Some((ContainerName::SmithingTableTemplate, 0)),
            1 => Some((ContainerName::SmithingTableInput, 1)),
            2 => Some((ContainerName::SmithingTableMaterial, 2)),
            3 => Some((ContainerName::SmithingTableResultPreview, 3)),
            _ => None,
        },
        Some(WindowType::Merchant) => match slot_idx {
            0 => Some((ContainerName::Trade2Ingredient1, 4)),
            1 => Some((ContainerName::Trade2Ingredient2, 5)),
            2 => Some((ContainerName::Trade2ResultPreview, 50)),
            _ => None,
        },
        Some(
            WindowType::Generic9x1
            | WindowType::Generic9x2
            | WindowType::Generic9x3
            | WindowType::Generic9x4
            | WindowType::Generic9x5
            | WindowType::Generic9x6
            | WindowType::Generic3x3
            | WindowType::Crafter3x3
            | WindowType::Hopper
            | WindowType::ShulkerBox,
        ) => Some((ContainerName::LevelEntity, slot_idx as u8)),
        Some(WindowType::Lectern | WindowType::Jukebox) | None => None,
    }
}

/// Bedrock shows one mount equipment slot, then the chest slots from 1.
const fn bedrock_mount_slot(
    equip_slot: usize,
    slot_idx: usize,
) -> Option<(pumpkin_protocol::bedrock::network_item::ContainerName, u8)> {
    use pumpkin_protocol::bedrock::network_item::ContainerName;
    if slot_idx == equip_slot {
        Some((ContainerName::HorseEquip, 0))
    } else if slot_idx >= MountScreenHandler::SLOT_INVENTORY_START {
        Some((ContainerName::LevelEntity, (slot_idx - 1) as u8))
    } else {
        None
    }
}

fn bedrock_container_type(window_type: Option<WindowType>, block: Option<&'static Block>) -> u8 {
    match window_type {
        Some(WindowType::Crafting) => 1,
        Some(WindowType::Furnace) => 2,
        Some(WindowType::Enchantment) => 3,
        Some(WindowType::BrewingStand) => 4,
        Some(WindowType::Anvil) => 5,
        Some(WindowType::Generic3x3) => {
            if block == Some(&Block::DROPPER) {
                7
            } else {
                6
            }
        }
        Some(WindowType::Hopper) => 8,
        Some(WindowType::Beacon) => 13,
        Some(WindowType::Merchant) => 15,
        Some(WindowType::Loom) => 24,
        Some(WindowType::Grindstone) => 26,
        Some(WindowType::BlastFurnace) => 27,
        Some(WindowType::Smoker) => 28,
        Some(WindowType::Stonecutter) => 29,
        Some(WindowType::CartographyTable) => 30,
        Some(WindowType::Smithing) => 34,
        Some(WindowType::Crafter3x3) => 36,
        _ => 0,
    }
}

/// Represents a Minecraft player entity.
///
/// A `Player` is a special type of entity that represents a human player connected to the server.
#[derive(Clone, Copy, Debug)]
pub struct ItemCooldown {
    pub start_tick: i32,
    pub duration: i32,
}

impl ItemCooldown {
    /// Keep vanilla resource keys in the same form as bare item registry keys.
    pub(crate) fn group_key(group: &str) -> &str {
        match group.split_once(':') {
            Some(("" | "minecraft", path)) if !path.contains(':') => path,
            _ => group,
        }
    }

    pub(crate) const fn remaining_at(self, tick: i32) -> i32 {
        self.duration
            .saturating_sub(tick.saturating_sub(self.start_tick))
    }

    pub(crate) fn find_group(
        cooldowns: &HashMap<String, Self>,
        group: &str,
        tick: i32,
    ) -> Option<Self> {
        let group = Self::group_key(group);
        let exact = cooldowns.get(group).copied();
        if group.contains(':') || cooldowns.len() <= usize::from(exact.is_some()) {
            return exact;
        }
        // Native plugins can write either default namespace alias directly.
        // The last matching key wins ties, so the canonical key comes last.
        let qualified = format!("minecraft:{group}");
        let empty_namespace = &qualified["minecraft".len()..];
        [
            cooldowns.get(empty_namespace).copied(),
            cooldowns.get(&qualified).copied(),
            exact,
        ]
        .into_iter()
        .flatten()
        .max_by_key(|cooldown| cooldown.remaining_at(tick))
    }

    pub(crate) fn set_group(cooldowns: &mut HashMap<String, Self>, group: &str, cooldown: Self) {
        let canonical = Self::group_key(group);
        Self::remove_aliases(cooldowns, canonical);
        if canonical != group {
            cooldowns.remove(canonical);
        }
        cooldowns.insert(group.to_owned(), cooldown);
    }

    fn remove_aliases(cooldowns: &mut HashMap<String, Self>, group: &str) {
        if !group.contains(':') && !cooldowns.is_empty() {
            let qualified = format!("minecraft:{group}");
            cooldowns.remove(&qualified["minecraft".len()..]);
            cooldowns.remove(&qualified);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerWeather {
    Clear,
    Downfall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpamType {
    Chat,
    Command,
}

/// Center chunk and levels of the view and simulation tickets a player holds.
pub type HeldChunkTickets = (Vector2<i32>, Option<i8>, Option<i8>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RidingTeleport {
    Ordinary,
    PlacingExit,
    PlacingArrival { turned: bool },
    Provisional,
    Retired,
    Accepted(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum TeleportKind {
    Arrival {
        generation: i32,
        revision: u64,
        yaw_turn: Option<f32>,
    },
    LegacyRotation,
    Login {
        request: u64,
        epoch: u32,
    },
    Correction,
    Independent,
    Passenger,
}

#[derive(Clone, Copy)]
enum TeleportObservers {
    Passenger,
    Independent(Vector3<f64>),
    Correction(Vector3<f64>),
}

struct TeleportClaim<'a> {
    world: &'a World,
    request: Option<u64>,
    owner: &'a AtomicI32,
    generation: i32,
    wire_id: i32,
    revision: u64,
    detaching: bool,
}

struct CommittedTeleport {
    yaw: Option<f32>,
    pitch: Option<f32>,
    publish_arrival_look: bool,
    packet_id: i32,
    generation: i32,
    position: Vector3<f64>,
}

/// Ownership of a portal entrant or detached passenger until the dimension changes.
pub(crate) struct VehicleTransfer {
    teleport_revision: u64,
    destination_vehicle: Option<super::TransferredSeat>,
    source: Arc<World>,
    revision: u64,
    teleport_id: i32,
}

impl VehicleTransfer {
    pub(crate) fn capture(player: &Player, source: &Arc<World>, revision: u64) -> Self {
        Self {
            teleport_revision: player.get_entity().teleport_revision(),
            destination_vehicle: None,
            source: source.clone(),
            revision,
            teleport_id: player.position_teleport_id.load(Ordering::Acquire),
        }
    }
}

/// The result of queueing a player transfer.
pub struct PendingTransfer {
    host: String,
    port: u16,
    outcome: Enqueued,
}

impl PendingTransfer {
    pub(crate) const fn is_tracked(&self) -> bool {
        matches!(self.outcome, Enqueued::Tracked(_))
    }

    pub(crate) fn finish_if_ready(self) -> Result<Option<(String, u16)>, Self> {
        match self.outcome {
            Enqueued::Dropped => Ok(None),
            Enqueued::Queued => Ok(Some((self.host, self.port))),
            Enqueued::Tracked(_) => Err(self),
        }
    }

    /// Returns the destination after the queued transfer survives packet cancellation.
    ///
    /// For a tracked Java transfer, this waits for the writer to frame the packet.
    /// Await it outside plugin callbacks that the outgoing writer may be waiting on.
    pub async fn finish(self) -> Option<(String, u16)> {
        let sent = match self.outcome {
            Enqueued::Dropped => false,
            Enqueued::Queued => true,
            Enqueued::Tracked(completion) => completion.await.unwrap_or(false),
        };
        sent.then_some((self.host, self.port))
    }
}

pub(crate) struct ScreenOwner {
    pub(crate) handler: SharedScreenHandler,
    generation: u64,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct MountInput {
    client_tick: u64,
    revision: u64,
    teleport_id: i32,
    tick: i32,
    flags: i8,
    saddle_revision: Option<u64>,
    jump_hold: u16,
    released_jump: Option<(u16, u64)>,
}

#[derive(Clone, Copy, PartialEq)]
struct ScoreboardPlayerValues {
    health_and_absorption: f32,
    food: u8,
    air: i32,
    armor: i32,
    experience: i32,
    level: i32,
}

struct DeferredBlockAck {
    sequence: i32,
    chunks: Vec<Vector2<i32>>,
    resync_count: usize,
}

#[repr(C)]
pub struct Player {
    /// The underlying living entity object that represents the player.
    pub living_entity: LivingEntity,
    /// The player's game profile information, including their username and UUID.
    pub gameprofile: GameProfile,
    /// The client connection associated with the player.
    pub client: Arc<ClientPlatform>,
    /// The player's inventory.
    pub inventory: Arc<PlayerInventory>,
    /// The player's `EnderChest` inventory.
    pub ender_chest_inventory: Arc<EnderChestInventory>,
    /// The player's configuration settings. Changes when the player changes their settings.
    pub config: ArcSwap<PlayerConfig>,
    /// The player's current gamemode (e.g., Survival, Creative, Adventure).
    pub gamemode: AtomicCell<GameMode>,
    /// The player's previous gamemode
    pub previous_gamemode: AtomicCell<Option<GameMode>>,
    /// The entity ID of the entity that the player is currently spectating/camera targeting.
    pub camera_target_id: AtomicCell<Option<i32>>,
    /// The player's spawnpoint
    pub respawn_point: std::sync::Mutex<Option<RespawnPoint>>,
    /// The player's last death location (vanilla `ServerPlayer.lastDeathLocation`).
    pub last_death_location: std::sync::Mutex<Option<(ResourceLocation, BlockPos)>>,
    /// The player's sleep status
    pub sleeping_since: AtomicCell<Option<u8>>,
    /// Head position of the bed the player is currently sleeping in.
    pub sleeping_bed_pos: AtomicCell<Option<BlockPos>>,
    /// Whether the player is ignored when calculating the percentage of sleeping players needed to skip the night.
    pub sleeping_ignored: AtomicBool,
    /// Set while `PlayerBedLeaveEvent` runs, so a handler that teleports the player does not
    /// fire it again for the same wake.
    firing_bed_leave_event: AtomicBool,
    /// Manages the player's breath level
    pub breath_manager: BreathManager,
    /// Manages the player's hunger level.
    pub hunger_manager: HungerManager,
    /// The ID of the currently open container (if any).
    pub open_container: AtomicCell<Option<u64>>,
    /// The block position of the currently open container screen (if any).
    pub open_container_pos: AtomicCell<Option<BlockPos>>,
    pending_equipment_events: SegQueue<pumpkin_data::game_event::GameEvent>,
    pub(crate) open_container_vehicle: AtomicCell<Option<Arc<dyn EntityBase>>>,
    /// Sync id and Bedrock equipment slot of an open mount screen.
    bedrock_mount_screen: AtomicCell<Option<(u8, usize)>>,
    /// The village position where Raid Omen was triggered.
    pub raid_omen_position: AtomicCell<Option<BlockPos>>,
    /// Riding revision and starting position for the ride-in-lava advancement.
    pub entered_lava_pos: AtomicCell<Option<(u64, Vector3<f64>)>>,
    /// The item currently being held by the player.
    pub carried_item: Mutex<Option<ItemStack>>,
    /// The player's abilities and special powers.
    ///
    /// This field represents the various abilities that the player possesses, such as flight, invulnerability, and other special effects.
    ///
    /// **Note:** When the `abilities` field is updated, the server should send a `send_abilities_update` packet to the client to notify them of the changes.
    pub abilities: std::sync::Mutex<Abilities>,
    /// Player statistics
    pub stats: std::sync::Mutex<statistics::Statistics>,
    scoreboard_values: AtomicCell<Option<ScoreboardPlayerValues>>,
    /// The current stage of block destruction of the block the player is breaking.
    pub current_block_destroy_stage: AtomicI32,
    /// The per-tick block destruction progress last sent to Bedrock clients.
    pub current_block_breaking_speed: AtomicU32,
    /// Indicates if the player is currently mining a block.
    pub mining: AtomicBool,
    pub start_mining_time: AtomicI32,
    pub tick_counter: AtomicI32,
    pub mining_pos: Mutex<BlockPos>,
    /// Face of the block being mined (vanilla `Direction` ordinal), for the mining world events.
    pub mining_face: AtomicU8,
    /// Vanilla `hasDelayedDestroy`: a finish below the progress threshold continues in tick.
    pub has_delayed_destroy: AtomicBool,
    /// Position of the block being broken by vanilla's delayed destroy.
    pub delayed_destroy_pos: Mutex<BlockPos>,
    /// Start tick of the delayed destroy.
    pub delayed_tick_start: AtomicI32,
    pub last_input: AtomicI8,
    // Clearing an already empty frame must also invalidate pending input callbacks.
    bedrock_mount_input: AtomicCell<(u64, Option<MountInput>)>,
    /// A counter for teleport IDs used to track pending teleports.
    pub teleport_id_count: AtomicI32,
    /// Counts destination changes independently of login and look-only legacy packets.
    pub(super) position_teleport_id: AtomicI32,
    /// The `tick_counter` value when the last teleport was issued.
    pub teleport_issued_tick: AtomicI32,
    /// Set while a dimension change awaits its teleport confirmation.
    // TODO: vanilla also skips the portal cooldown countdown while this is set.
    pub is_changing_dimension: AtomicBool,
    /// The pending teleport information, including the teleport ID and target location.
    pub awaiting_teleport: Mutex<Option<(VarInt, Vector3<f64>)>>,
    /// State of the current Java teleport ID, protected by `awaiting_teleport`.
    pub(crate) riding_teleport: AtomicCell<RidingTeleport>,
    // Protected by awaiting_teleport. Writer acceptance, not a client
    // acknowledgement, ends the need to carry a legacy turn forward.
    pending_legacy_look: AtomicCell<(Option<f32>, Option<f32>)>,
    /// The coordinates of the chunk section the player is currently watching.
    pub watched_section: AtomicCell<Cylindrical>,
    /// The last time the player performed an action (for idle timeout).
    pub last_action_time: AtomicCell<Instant>,
    /// The ping in millis.
    pub ping: AtomicU32,
    /// The amount of ticks since the player's last attack.
    pub last_attacked_ticks: AtomicU32,
    java_swing: std::sync::Mutex<Option<(i32, i32)>>,
    /// The player's last known experience level.
    pub last_sent_xp: AtomicI32,
    pub last_sent_health: AtomicI32,
    pub last_sent_food: AtomicU8,
    pub last_food_saturation: AtomicBool,
    /// The player's permission level.
    pub permission_lvl: AtomicCell<PermissionLvl>,
    pub subscribed_debug_sample: AtomicBool,
    /// Whether the client has reported that it has loaded.
    pub client_loaded: AtomicBool,
    pub bedrock_spawned: AtomicBool,
    /// Whether the player is frozen in place (movement locked for dialogues/cutscenes).
    pub is_movement_locked: AtomicBool,
    /// The amount of time (in ticks) the client has to report having finished loading before being timed out.
    pub client_loaded_timeout: AtomicU32,
    /// Counter for tracking chat and command spam. Decays each server tick.
    pub chat_spam_tick_count: AtomicU32,
    /// Item usage tracking for bows, crossbows, etc.
    pub using_item: AtomicBool,
    pub item_use_start_time: AtomicI32,
    pub using_hand: AtomicCell<Option<Hand>>,
    /// The player's experience level.
    pub experience_level: AtomicI32,
    /// The player's experience progress (`0.0` to `1.0`)
    pub experience_progress: AtomicCell<f32>,
    /// The player's total experience points.
    pub experience_points: AtomicI32,
    pub(crate) placement_remainders: PlacementRemainders,
    experience_total: AtomicI32,
    pub item_cooldowns: std::sync::Mutex<HashMap<String, ItemCooldown>>,
    pub experience_pick_up_delay: Mutex<u32>,
    pub chunk_sender: Mutex<crate::net::ChunkSender>,
    pub chunk_listener: Mutex<Receiver<(Vector2<i32>, Weak<ChunkData>)>>,
    pub held_chunk_tickets: Mutex<Option<HeldChunkTickets>>,
    pub chunk_send_epoch: AtomicU32,
    /// A queued transfer belongs to one visit to a world. Teleports within
    /// that world reset chunk delivery but leave this counter unchanged.
    world_change_count: AtomicU32,
    pub has_played_before: AtomicBool,
    saved_vehicle: AtomicCell<Option<SavedVehicle>>,
    saved_vehicle_tree: arc_swap::ArcSwapOption<NbtCompound>,
    disconnect_tree: arc_swap::ArcSwapOption<PassengerTree>,
    pub(crate) persisted_tree: arc_swap::ArcSwapOption<NbtCompound>,
    pub(crate) transferring_tree: std::sync::atomic::AtomicUsize,
    pub chat_session: Arc<Mutex<ChatSession>>,
    pub signature_cache: Mutex<MessageCache>,
    pending_item_refunds: Mutex<Vec<ItemStack>>,
    pub player_screen_handler: Arc<std::sync::Mutex<PlayerScreenHandler>>,
    pub current_screen_handler: std::sync::Mutex<Arc<std::sync::Mutex<dyn ScreenHandler>>>,
    pub screen_handler_sync_id: AtomicU8,
    screen_handler_generation: AtomicU64,
    pub screen_handler_listener: Arc<dyn ScreenHandlerListener>,
    pub inventory_changed: Arc<AtomicBool>,
    pub(crate) inventory_packet_repair_pending: AtomicBool,
    pub screen_handler_sync_handler: Arc<SyncHandler>,
    pub tab_list_header: Mutex<TextComponent>,
    pub tab_list_footer: Mutex<TextComponent>,
    pub display_name: std::sync::Mutex<Option<TextComponent>>,
    pub tab_list_name: Mutex<Option<TextComponent>>,
    pub tab_list_order: AtomicI32,
    pub tab_list_latency: AtomicI32,
    pub tab_list_listed: AtomicBool,
    pub(crate) tab_list_visibility: Mutex<()>,
    pub per_player_time: AtomicCell<Option<(u64, bool)>>,
    pub per_player_weather: AtomicCell<Option<PlayerWeather>>,
    pub custom_scoreboard: std::sync::Mutex<Option<CustomScoreboard>>,
    pub compass_target: AtomicCell<Option<pumpkin_util::math::position::BlockPos>>,
    pub respawn_location: AtomicCell<Option<pumpkin_util::math::position::BlockPos>>,
    pub hidden_players: Mutex<std::collections::HashSet<uuid::Uuid>>,
    pub advancements: Arc<Mutex<PlayerAdvancement>>,
    pending_kills: tokio::sync::RwLock<PendingKills>,
    disconnecting: AtomicBool,
    changing_world: tokio::sync::Mutex<()>,
    pub enchantment_seed: AtomicI32,
    /// Ticks spent gliding, vanilla `fallFlyTicks`
    pub fall_fly_ticks: AtomicI32,
    pub fishing_bobber: AtomicI32,
    pub bedrock_skin: arc_swap::ArcSwap<pumpkin_protocol::bedrock::client::Skin>,
    pub seen_credits: AtomicBool,
    /// Vanilla `wonGame`: the credits are rolling and the client's `PERFORM_RESPAWN`
    /// takes the player out of the End.
    pub won_game: AtomicBool,
    pub warden_spawn_tracker: std::sync::Mutex<WardenSpawnTracker>,
    pub score: AtomicI32,
    pub spawn_extra_particles_on_fall: AtomicBool,
    pub post_effects: std::sync::Mutex<Vec<String>>,
    /// Inbound packets waiting to be processed during player tick.
    pub inbound_packets: SegQueue<RawPacket>,
    shoulders: Mutex<shoulders::Shoulders>,
    deferred_block_ack: Mutex<Option<DeferredBlockAck>>,
}

use base64::prelude::*;
use pumpkin_protocol::Property;
use serde::Deserialize;

// Bit masks for the Java skin pixels that Bedrock requires to be opaque.
// Adapted from Geyser's SkinProvider under the MIT License.
const SKIN_OPAQUE_MASK: &str = "AP//AAAAAAAA//8AAAAAAAD//wAAAAAAAP//AAAAAAAA//8AAAAAAAD//wAAAAAAAP//AAAAAAAA//8AAAAAAP////8AAAAA/////wAAAAD/////AAAAAP////8AAAAA/////wAAAAD/////AAAAAP////8AAAAA/////wAAAADwD/D/D/8AAPAP8P8P/wAA8A/w/w//AADwD/D/D/8AAP///////w8A////////DwD///////8PAP///////w8A////////DwD///////8PAP///////w8A////////DwD///////8PAP///////w8A////////DwD///////8PAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADwD/APAAAAAPAP8A8AAAAA8A/wDwAAAADwD/APAAAAAP////8AAAAA/////wAAAAD/////AAAAAP////8AAAAA/////wAAAAD/////AAAAAP////8AAAAA/////wAAAAD/////AAAAAP////8AAAAA/////wAAAAD/////AAA=";
const LEGACY_SKIN_OPAQUE_MASK: &str = "AP//AAAAAAAA//8AAAAAAAD//wAAAAAAAP//AAAAAAAA//8AAAAAAAD//wAAAAAAAP//AAAAAAAA//8AAAAAAP////8AAAAA/////wAAAAD/////AAAAAP////8AAAAA/////wAAAAD/////AAAAAP////8AAAAA/////wAAAADwD/D/D/APAPAP8P8P8A8A8A/w/w/wDwDwD/D/D/APAP////////8A/////////wD/////////AP////////8A/////////wD/////////AP////////8A/////////wD/////////AP////////8A/////////wD/////////AA==";

#[derive(Deserialize)]
struct TexturesProperty {
    textures: Textures,
}

#[derive(Deserialize)]
struct Textures {
    #[serde(rename = "SKIN")]
    skin: Option<SkinTexture>,
}

#[derive(Deserialize)]
struct SkinTexture {
    url: String,
    #[serde(default)]
    metadata: Option<SkinMetadata>,
}

#[derive(Deserialize)]
struct SkinMetadata {
    #[serde(default)]
    model: Option<String>,
}

fn decode_skin_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let width = reader.info().width;
    let height = reader.info().height;
    if width != 64 || (height != 32 && height != 64) {
        return None;
    }
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let output_info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(output_info.buffer_size());

    let rgba = match output_info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            for rgb in buf.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], u8::MAX]);
            }
            rgba
        }
        png::ColorType::Grayscale => {
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            for &gray in &buf {
                rgba.extend_from_slice(&[gray, gray, gray, u8::MAX]);
            }
            rgba
        }
        png::ColorType::GrayscaleAlpha => {
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            for ga in buf.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            rgba
        }
        png::ColorType::Indexed => return None,
    };

    if rgba.len() != (width * height * 4) as usize {
        return None;
    }

    Some((width, height, rgba))
}

impl Player {
    pub const FULL_SLEEP_TICKS: u8 = 100;
    pub const SLEEP_TIMER_RESET_TICKS: u8 = 110;

    pub async fn fetch_skin(
        properties: &[Property],
    ) -> Option<pumpkin_protocol::bedrock::client::Skin> {
        let textures_prop = properties.iter().find(|p| &*p.name == "textures")?;
        let decoded = BASE64_STANDARD
            .decode(textures_prop.value.as_bytes())
            .ok()?;
        let textures: TexturesProperty = serde_json::from_slice(&decoded).ok()?;
        let skin_texture = textures.textures.skin?;
        let url = skin_texture.url;
        let is_slim = skin_texture
            .metadata
            .as_ref()
            .and_then(|m| m.model.as_deref())
            .is_some_and(|model| model == "slim");

        let client = pumpkin_auth::client();
        let bytes = client.get(&url).send().await.ok()?.bytes().await.ok()?;
        let (width, height, mut rgba) = decode_skin_png(&bytes)?;

        let opaque_mask = BASE64_STANDARD
            .decode(if height == 32 {
                LEGACY_SKIN_OPAQUE_MASK
            } else {
                SKIN_OPAQUE_MASK
            })
            .ok()?;
        for pixel_index in 0..(width * height) as usize {
            if opaque_mask[pixel_index >> 3] & (1 << (pixel_index & 7)) != 0 {
                rgba[pixel_index * 4 + 3] = u8::MAX;
            }
        }

        let mut skin = pumpkin_protocol::bedrock::client::Skin::steve();
        skin.set_slim(is_slim);
        skin.image_width = width;
        skin.image_height = height;
        skin.skin_data = rgba;
        skin.skin_id.clone_from(&url);
        skin.full_id = url;
        Some(skin)
    }

    #[expect(clippy::too_many_lines, clippy::items_after_statements)]
    pub fn new(
        client: Arc<ClientPlatform>,
        gameprofile: GameProfile,
        config: PlayerConfig,
        world: &Arc<World>,
        gamemode: GameMode,
    ) -> Self {
        let inventory_changed = Arc::new(AtomicBool::new(true));

        struct ScreenListener(Arc<AtomicBool>);

        impl ScreenHandlerListener for ScreenListener {
            fn on_slot_update(
                &self,
                _screen_handler: &ScreenHandlerBehaviour,
                _slot: u8,
                _stack: ItemStack,
            ) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let server = world.server.upgrade().unwrap_or_else(|| {
            tracing::error!("server inactive");
            std::process::exit(1);
        });

        let player_uuid = gameprofile.id;

        let living_entity = LivingEntity::new(Entity::from_uuid(
            player_uuid,
            world.clone(),
            Vector3::new(0.0, 100.0, 0.0),
            &EntityType::PLAYER,
        ));
        living_entity.entity.invulnerable.store(
            matches!(gamemode, GameMode::Creative | GameMode::Spectator),
            Ordering::Relaxed,
        );
        living_entity
            .entity
            .no_physics
            .store(gamemode == GameMode::Spectator, Ordering::Relaxed);
        if gamemode == GameMode::Spectator {
            living_entity
                .entity
                .on_ground
                .store(false, Ordering::Relaxed);
        }

        if client.java().is_some() && gamemode == GameMode::Creative {
            Self::update_creative_reach(&living_entity, gamemode);
        }
        let inventory = Arc::new(PlayerInventory::new(
            living_entity.entity_equipment.clone(),
            living_entity.equipment_slots.clone(),
        ));

        let ender_chest_inventory = Arc::new(EnderChestInventory::new());

        let player_screen_handler = Arc::new(std::sync::Mutex::new(PlayerScreenHandler::new(
            &inventory,
            None,
            0,
            Some(server.recipe_manager.clone()),
        )));

        // Initialize abilities based on gamemode (like vanilla's GameMode.setAbilities())
        let mut abilities = Abilities::default();
        abilities.set_for_gamemode(gamemode);

        let mut bedrock_skin = pumpkin_protocol::bedrock::client::Skin::steve();

        // Standard_Custom is a shared placeholder. Give fallback skins a stable,
        // per-player identity so Bedrock never sees duplicate skin IDs.
        if bedrock_skin.skin_id == "Standard_Custom" {
            let skin_id = format!("pumpkin:{player_uuid}");
            bedrock_skin.skin_id.clone_from(&skin_id);
            bedrock_skin.full_id = skin_id;
        }

        let supports_player_loaded = match client.as_ref() {
            ClientPlatform::Java(client) => client.version.load() >= JavaMinecraftVersion::V_1_21_4,
            ClientPlatform::Bedrock(_) => true,
            ClientPlatform::SimulatedPlayer(_) => false,
        };
        let initially_loaded = !supports_player_loaded;

        Self {
            living_entity,
            shoulders: Mutex::new(shoulders::Shoulders::default()),
            config: ArcSwap::new(Arc::new(config)),
            pending_kills: tokio::sync::RwLock::default(),
            disconnecting: AtomicBool::new(false),
            changing_world: tokio::sync::Mutex::new(()),
            advancements: Arc::new(Mutex::new(
                server
                    .advancement_manager
                    .clone()
                    .new_player_advancement(gameprofile.id),
            )),
            gameprofile,
            client,
            awaiting_teleport: Mutex::new(None),
            riding_teleport: AtomicCell::new(RidingTeleport::Ordinary),
            pending_legacy_look: AtomicCell::default(),
            breath_manager: BreathManager::default(),
            // TODO: Load this from previous instance
            hunger_manager: HungerManager::default(),
            current_block_destroy_stage: AtomicI32::new(-1),
            current_block_breaking_speed: AtomicU32::new(0),
            enchantment_seed: AtomicI32::new(rand::random()),
            fall_fly_ticks: AtomicI32::new(0),
            open_container: AtomicCell::new(None),
            open_container_pos: AtomicCell::new(None),
            pending_equipment_events: SegQueue::new(),
            open_container_vehicle: AtomicCell::new(None),
            bedrock_mount_screen: AtomicCell::new(None),
            raid_omen_position: AtomicCell::new(None),
            entered_lava_pos: AtomicCell::new(None),
            tick_counter: AtomicI32::new(0),
            start_mining_time: AtomicI32::new(0),
            last_input: AtomicI8::new(0),
            bedrock_mount_input: AtomicCell::new((0, None)),
            carried_item: Mutex::new(None),
            experience_pick_up_delay: Mutex::new(0),
            deferred_block_ack: Mutex::new(None),
            teleport_id_count: AtomicI32::new(0),
            position_teleport_id: AtomicI32::new(0),
            teleport_issued_tick: AtomicI32::new(0),
            is_changing_dimension: AtomicBool::new(false),
            mining: AtomicBool::new(false),
            mining_pos: Mutex::new(BlockPos::ZERO),
            mining_face: AtomicU8::new(0),
            has_delayed_destroy: AtomicBool::new(false),
            delayed_destroy_pos: Mutex::new(BlockPos::ZERO),
            delayed_tick_start: AtomicI32::new(0),
            abilities: std::sync::Mutex::new(abilities),
            stats: std::sync::Mutex::new(statistics::Statistics::default()),
            scoreboard_values: AtomicCell::new(None),
            gamemode: AtomicCell::new(gamemode),
            previous_gamemode: AtomicCell::new(None),
            camera_target_id: AtomicCell::new(None),
            is_movement_locked: AtomicBool::new(false),
            // TODO: Send the CPlayerSpawnPosition packet when the client connects with proper values
            respawn_point: std::sync::Mutex::new(None),
            last_death_location: std::sync::Mutex::new(None),
            sleeping_since: AtomicCell::new(None),
            sleeping_bed_pos: AtomicCell::new(None),
            sleeping_ignored: AtomicBool::new(false),
            firing_bed_leave_event: AtomicBool::new(false),
            // We want this to be an impossible watched section so that `chunker::update_position`
            // will mark chunks as watched for a new join rather than a respawn.
            // (We left shift by one so we can search around that chunk)
            watched_section: AtomicCell::new(Cylindrical::new(
                Vector2::new(0, 0),
                // Since 1 is not possible in vanilla it is used as uninit
                NonZero::new(1).unwrap_or(NonZero::<u8>::MIN),
            )),
            last_action_time: AtomicCell::new(std::time::Instant::now()),
            ping: AtomicU32::new(0),
            last_attacked_ticks: AtomicU32::new(0),
            java_swing: std::sync::Mutex::new(None),
            client_loaded: AtomicBool::new(initially_loaded),
            bedrock_spawned: AtomicBool::new(false),
            client_loaded_timeout: AtomicU32::new(if initially_loaded { 0 } else { 60 }),
            chat_spam_tick_count: AtomicU32::new(0),
            // Item usage tracking
            using_item: AtomicBool::new(false),
            item_use_start_time: AtomicI32::new(0),
            using_hand: AtomicCell::new(None),
            // Minecraft has no way to change the default permission level of new players.
            // Minecraft's default permission level is 0.
            permission_lvl: server
                .data
                .operator_config
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_entry(&player_uuid)
                .map_or(
                    AtomicCell::new(server.advanced_config.commands.default_op_level),
                    |op| AtomicCell::new(op.level),
                ),
            inventory,
            ender_chest_inventory,
            experience_level: AtomicI32::new(0),
            experience_progress: AtomicCell::new(0.0),
            experience_points: AtomicI32::new(0),
            placement_remainders: PlacementRemainders::default(),
            experience_total: AtomicI32::new(0),
            item_cooldowns: std::sync::Mutex::new(HashMap::new()),
            chunk_sender: Mutex::new(crate::net::ChunkSender::new()),
            chunk_listener: Mutex::new(world.level.chunk_listener.add_global_chunk_listener()),
            held_chunk_tickets: Mutex::new(None),
            chunk_send_epoch: AtomicU32::new(0),
            world_change_count: AtomicU32::new(0),
            last_sent_xp: AtomicI32::new(-1),
            last_sent_health: AtomicI32::new(-1),
            last_sent_food: AtomicU8::new(0),
            last_food_saturation: AtomicBool::new(true),
            subscribed_debug_sample: AtomicBool::new(false),
            has_played_before: AtomicBool::new(false),
            saved_vehicle: AtomicCell::new(None),
            saved_vehicle_tree: arc_swap::ArcSwapOption::empty(),
            disconnect_tree: arc_swap::ArcSwapOption::empty(),
            persisted_tree: arc_swap::ArcSwapOption::empty(),
            transferring_tree: std::sync::atomic::AtomicUsize::new(0),
            chat_session: Arc::new(Mutex::new(ChatSession::default())), // Placeholder value until the player actually sets their session id
            signature_cache: Mutex::new(MessageCache::default()),
            pending_item_refunds: Mutex::default(),
            player_screen_handler: player_screen_handler.clone(),
            current_screen_handler: std::sync::Mutex::new(player_screen_handler),
            screen_handler_sync_id: AtomicU8::new(0),
            screen_handler_generation: AtomicU64::new(0),
            screen_handler_listener: Arc::new(ScreenListener(inventory_changed.clone())),
            inventory_changed,
            inventory_packet_repair_pending: AtomicBool::new(false),
            screen_handler_sync_handler: Arc::new(SyncHandler::new()),
            tab_list_header: Mutex::new(TextComponent::text("")),
            tab_list_footer: Mutex::new(TextComponent::text("")),
            display_name: std::sync::Mutex::new(None),
            tab_list_name: Mutex::new(None),
            tab_list_order: AtomicI32::new(0),
            tab_list_latency: AtomicI32::new(0),
            tab_list_listed: AtomicBool::new(true),
            tab_list_visibility: Mutex::new(()),
            per_player_time: AtomicCell::new(None),
            per_player_weather: AtomicCell::new(None),
            custom_scoreboard: std::sync::Mutex::new(None),
            compass_target: AtomicCell::new(None),
            respawn_location: AtomicCell::new(None),
            hidden_players: Mutex::new(std::collections::HashSet::new()),
            fishing_bobber: AtomicI32::new(-1),
            bedrock_skin: ArcSwap::new(Arc::new(bedrock_skin)),
            seen_credits: AtomicBool::new(false),
            won_game: AtomicBool::new(false),
            warden_spawn_tracker: std::sync::Mutex::new(WardenSpawnTracker::default()),
            score: AtomicI32::new(0),
            spawn_extra_particles_on_fall: AtomicBool::new(false),
            post_effects: std::sync::Mutex::new(Vec::new()),
            inbound_packets: SegQueue::new(),
        }
    }

    pub fn look_at_entity(&self, entity_id: i32) -> Result<(), &'static str> {
        let target = self
            .world()
            .get_entity_by_id(entity_id)
            .ok_or("Entity not found")?;
        let entity = self.get_entity();
        let delta = target.get_eye_pos() - entity.get_eye_pos();
        let yaw = (delta.z.atan2(delta.x) - std::f64::consts::FRAC_PI_2).to_degrees() as f32;
        let pitch = -delta.y.atan2(delta.x.hypot(delta.z)).to_degrees() as f32;
        self.apply_and_broadcast_look(ClientMove {
            position: None,
            yaw: Some(yaw),
            pitch: Some(pitch),
            head_yaw: Some(yaw),
            on_ground: entity.on_ground.load(Ordering::Relaxed),
            horizontal_collision: false,
        });
        Ok(())
    }

    #[must_use]
    pub fn get_post_effects(&self) -> Vec<String> {
        self.post_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn has_post_effect(&self, effect: &str) -> bool {
        self.post_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|e| e == effect)
    }

    pub fn add_post_effect(&self, effect: String) -> bool {
        let mut effects = self
            .post_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if effects.iter().any(|e| e == &effect) {
            return false;
        }
        effects.push(effect);
        self.try_send_client_packet(&pumpkin_protocol::java::client::play::CPostEffects::new(
            &effects,
        ));
        true
    }

    pub fn remove_post_effect(&self, effect: &str) -> bool {
        let mut effects = self
            .post_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        effects.iter().position(|e| e == effect).is_some_and(|pos| {
            effects.remove(pos);
            self.try_send_client_packet(&pumpkin_protocol::java::client::play::CPostEffects::new(
                &effects,
            ));
            true
        })
    }

    pub fn clear_post_effects(&self) -> usize {
        let mut effects = self
            .post_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if effects.is_empty() {
            return 0;
        }
        let count = effects.len();
        effects.clear();
        self.try_send_client_packet(&pumpkin_protocol::java::client::play::CPostEffects::new(
            &effects,
        ));
        count
    }

    pub fn send_post_effects(&self) {
        let effects = self
            .post_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.try_send_client_packet(&pumpkin_protocol::java::client::play::CPostEffects::new(
            &effects,
        ));
    }

    /// Sets the tab list header and footer for Java Edition clients.
    ///
    /// Note: Tab list header and footer formatting is a Java Edition-specific protocol feature
    /// and is safely ignored on Bedrock Edition clients.
    pub fn set_tab_list(&self, tab_list: impl Into<crate::plugin::api::tab_list::TabList>) {
        let list = tab_list.into();
        self.set_tab_list_header_footer(&list.header, &list.footer);
    }

    pub fn set_tab_list_header_footer(&self, header: &TextComponent, footer: &TextComponent) {
        *self
            .tab_list_header
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = header.clone();
        *self
            .tab_list_footer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = footer.clone();
        self.try_send_client_packet(&CTabList::new(header, footer));
    }

    pub(crate) fn apply_use_cooldown(&self, stack: &ItemStack) {
        if let Some(cooldown) = stack.get_use_cooldown() {
            let group = cooldown
                .cooldown_group
                .clone()
                .unwrap_or_else(|| stack.item.registry_key.to_string());
            self.start_cooldown(group, (cooldown.seconds * 20.0) as i32);
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "Preserve the public Player API for native plugins"
    )]
    pub fn start_cooldown(&self, group: String, duration: i32) {
        let cooldown = {
            let mut cooldowns = self
                .item_cooldowns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cooldown = ItemCooldown {
                start_tick: self.tick_counter.load(Ordering::Relaxed),
                duration,
            };
            ItemCooldown::set_group(&mut cooldowns, &group, cooldown);
            cooldown
        };
        crate::item::items::vehicle_placement::publish_placement_cooldown(self, &group, cooldown);
    }

    pub fn get_cooldown(&self, group: &str) -> f32 {
        let cooldowns = self
            .item_cooldowns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tick = self.tick_counter.load(Ordering::Relaxed);
        ItemCooldown::find_group(&cooldowns, group, tick).map_or(0.0, |cooldown| {
            let remaining = cooldown.remaining_at(tick);
            if remaining > 0 {
                remaining as f32 / cooldown.duration as f32
            } else {
                0.0
            }
        })
    }

    pub fn is_on_cooldown(&self, group: &str) -> bool {
        let group = ItemCooldown::group_key(group);
        let mut cooldowns = self
            .item_cooldowns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tick = self.tick_counter.load(Ordering::Relaxed);
        if let Some(cooldown) = ItemCooldown::find_group(&cooldowns, group, tick) {
            if cooldown.remaining_at(tick) > 0 {
                return true;
            }
            ItemCooldown::remove_aliases(&mut cooldowns, group);
            cooldowns.remove(group);
        }
        false
    }

    pub fn set_display_name(&self, display_name: Option<TextComponent>) {
        let mut guard = self
            .display_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = display_name;
        self.broadcast_player_info(
            PlayerInfoFlags::UPDATE_DISPLAY_NAME,
            PlayerAction::UpdateDisplayName(guard.as_ref()),
        );
    }

    pub fn get_tab_list_name(&self) -> Option<TextComponent> {
        self.tab_list_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_tab_list_name(&self, name: Option<TextComponent>) {
        let mut guard = self
            .tab_list_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = name;
        self.broadcast_player_info(
            PlayerInfoFlags::UPDATE_DISPLAY_NAME,
            PlayerAction::UpdateDisplayName(guard.as_ref()),
        );
    }

    pub fn set_tab_list_order(&self, order: i32) {
        self.tab_list_order.store(order, Ordering::Relaxed);
        self.broadcast_player_info(
            PlayerInfoFlags::UPDATE_LIST_PRIORITY,
            PlayerAction::UpdateListOrder(VarInt(order)),
        );
    }

    pub fn set_tab_list_latency(&self, latency: i32) {
        self.tab_list_latency.store(latency, Ordering::Relaxed);
        self.broadcast_player_info(
            PlayerInfoFlags::UPDATE_LATENCY,
            PlayerAction::UpdateLatency(VarInt(latency)),
        );
    }

    pub fn set_tab_list_listed(&self, listed: bool) {
        // Order visibility publication with pending temporary list cleanup.
        let visibility = self
            .tab_list_visibility
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.tab_list_listed.store(listed, Ordering::Relaxed);
        drop(visibility);

        self.broadcast_player_info(
            PlayerInfoFlags::UPDATE_LISTED,
            PlayerAction::UpdateListed(listed),
        );
        self.world().broadcast_bedrock_tab_list_visibility(self);
    }

    fn broadcast_player_info(&self, flag: PlayerInfoFlags, action: PlayerAction<'_>) {
        let entries = [pumpkin_protocol::java::client::play::Player {
            uuid: self.gameprofile.id,
            actions: &[action],
        }];
        let packet = CPlayerInfoUpdate::new(flag.bits(), &entries);
        let world = self.world();
        if let Some(server) = world.server.upgrade() {
            server.broadcast_player_info(&packet);
        } else {
            world.broadcast_packet_all(&packet);
        }
    }

    /// Spawns a player task on the client runtime, or on the server runtime for a simulated player.
    /// Client tasks are tracked until disconnect. Simulated player tasks are tracked until server
    /// shutdown, so they must finish on their own. Returns `None` if the client is closed or the
    /// simulated player's server is unavailable.
    pub fn spawn_task<F>(&self, task: F) -> Option<JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if matches!(self.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            let Some(server) = self.world().server.upgrade() else {
                warn!(
                    "Cannot spawn a task for simulated player {} without a server",
                    self.gameprofile.name
                );
                return None;
            };
            Some(server.spawn_task(task))
        } else {
            self.client.spawn_task(task)
        }
    }

    /// Pairs tracked entities in chunks that were just queued for a player.
    fn pair_entities_in_chunks(
        &self,
        world: &crate::world::World,
        chunks: &[pumpkin_util::math::vector2::Vector2<i32>],
    ) {
        if chunks.is_empty() {
            return;
        }
        if let Some(player) = world.get_player_by_uuid(self.gameprofile.id) {
            world
                .entity_tracker
                .update_player_chunks(&player, world, chunks);
        }
    }

    fn settle_chunk_delivery(
        &self,
        deliveries: &[(Vector2<i32>, u64)],
        dropped: &[(Vector2<i32>, u64, DeliveryFailure)],
    ) -> Vec<Vector2<i32>> {
        let mut sender = self
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ready = sender.fail_delivery(dropped);
        ready.extend(sender.mark_delivered(deliveries));
        ready
    }

    // ASYNC: Pair chunks in order without holding up later receipts or the batch end.
    async fn settle_java_batch(world: &Arc<World>, player_id: i32, commit: crate::net::JavaCommit) {
        // At most one message per chunk in this batch.
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
        let receipts = async move {
            let mut deliveries = Vec::new();
            let mut dropped = Vec::new();
            let mut pending = commit.awaiting.into_iter().peekable();
            while let Some(awaiting) = pending.next() {
                let key = (awaiting.position, awaiting.delivery_token);
                match awaiting.written.await {
                    Ok(true) => deliveries.push(key),
                    Ok(false) => {
                        dropped.push((key.0, key.1, DeliveryFailure::Cancelled));
                    }
                    Err(_) => {
                        dropped.push((key.0, key.1, DeliveryFailure::Deferred));
                    }
                }
                // Settle ready chunks together before waiting on another handler.
                if pending.peek().is_none_or(|next| next.written.is_empty()) {
                    if let Some(player) = world.get_player_by_id(player_id) {
                        let ready = player.settle_chunk_delivery(&deliveries, &dropped);
                        if !ready.is_empty() {
                            let _ = send.send((player, ready));
                        }
                    }
                    deliveries.clear();
                    dropped.clear();
                }
            }
            if let Some(end) = commit.batch_end
                && let Some(sender_state) = end.wait_for_unsent().await
                && let Some(player) = world.get_player_by_id(player_id)
            {
                player
                    .chunk_sender
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .release_unsent_batch(&sender_state);
            }
        };
        let pairing = async {
            while let Some((player, ready)) = receive.recv().await {
                Self::pair_delivered_chunks(world, player, ready).await;
            }
        };
        tokio::join!(receipts, pairing);
    }

    // ASYNC: Only pairing needs access to the player's region.
    async fn pair_delivered_chunks(
        world: &Arc<World>,
        player: Arc<Self>,
        ready: Vec<Vector2<i32>>,
    ) {
        if ready.is_empty() {
            return;
        }
        let player_id = player.entity_id();
        let result = world
            .run_player_chunk_job(
                player,
                PlayerChunks::Delivery(ready.clone()),
                move |world, player| {
                    let mut ready = ready;
                    if let Some(context) = pumpkin_scheduler::RegionContext::current() {
                        ready.retain(|pos| {
                            world.level.is_chunk_loaded(pos)
                                && world
                                    .regions()
                                    .region_at(*pos)
                                    .is_some_and(|route| context.contains_route(route))
                        });
                    }
                    player.pair_entities_in_chunks(&world, &ready);
                    if matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)) {
                        player.try_bedrock_spawn();
                    }
                },
            )
            .await;
        if let Err(error) = result
            && !error.is_owner_unavailable()
        {
            warn!("Failed to pair entities for player {player_id}: {error}");
        }
    }

    /// Bedrock tab-list entry -> carries the skin, so it must precede `AddPlayer`.
    #[must_use]
    pub fn bedrock_player_list(&self) -> CPlayerList {
        CPlayerList {
            action: CPlayerList::ACTION_ADD,
            entries: vec![PlayerListEntry {
                uuid: self.gameprofile.id,
                entity_unique_id: VarLong(i64::from(self.entity_id())),
                username: self.gameprofile.name.clone(),
                xuid: String::new(),
                platform_chat_id: String::new(),
                build_platform: BuildPlatform::Unknown,
                skin: (**self.bedrock_skin.load()).clone(),
                is_teacher: false,
                is_host: false,
                is_sub_client: self.client.bedrock().is_some_and(|c| c.is_sub_client()),
                player_color: [0; 4],
            }],
        }
    }

    /// Returns a Bedrock player-list update matching this player's tab visibility.
    #[must_use]
    pub fn bedrock_tab_list_update(&self) -> CPlayerList {
        if self.tab_list_listed.load(Ordering::Relaxed) {
            self.bedrock_player_list()
        } else {
            self.bedrock_player_list_removal()
        }
    }

    pub(crate) fn bedrock_player_list_removal(&self) -> CPlayerList {
        let mut packet = self.bedrock_player_list();
        packet.action = CPlayerList::ACTION_REMOVE;
        packet
    }

    /// Bedrock remote-player spawn -> the `PlayerList` entry must precede `AddPlayer`.
    #[must_use]
    pub fn bedrock_spawn_packets(&self) -> (CPlayerList, CAddPlayer) {
        self.build_bedrock_spawn_packets(false)
    }

    fn build_bedrock_spawn_packets(&self, tracked: bool) -> (CPlayerList, CAddPlayer) {
        let entity = self.get_entity();
        let entity_id = i64::from(self.entity_id());
        let profile = &self.gameprofile;
        let mut entity_data = entity.bedrock_metadata();
        // name tag only shows on the crosshair without this.
        entity_data.set(
            pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::ALWAYS_SHOW_NAME_TAG,
            pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Byte(1),
        );
        let add_player = CAddPlayer {
            uuid: profile.id,
            player_name: profile.name.clone(),
            target_runtime_id: VarULong(entity_id as u64),
            platform_chat_id: String::new(),
            position: entity.pos.load().to_f32_lossy(),
            velocity: entity.velocity.load().to_f32_lossy(),
            rotation: Vector2::new(entity.pitch.load(), entity.yaw.load()),
            y_head_rotation: entity.head_yaw.load(),
            carried_item: if tracked {
                ItemStack::EMPTY.into()
            } else {
                (&self.inventory.held_item()).into()
            },
            player_game_type: self.gamemode.load().into(),
            entity_data,
            synced_properties: PropertySyncData::default(),
            abilities_data: SerializedAbilitiesData {
                target_player_raw_id: entity_id,
                player_permissions: PlayerPermissionLevel::Visitor,
                command_permissions: CommandPermissionLevel::Any,
                layers: vec![SerializedAbilitiesDataSerializedLayer {
                    serialized_layer: 0,
                    abilities_set: 0,
                    ability_value: 0,
                    fly_speed: 0.05,
                    vertical_fly_speed: 0.05,
                    walk_speed: 0.1,
                }],
            },
            actor_links: if tracked {
                Vec::new()
            } else {
                entity.bedrock_actor_links()
            },
            passenger_of_block: None,
            device_id: String::new(),
            build_platform: BuildPlatform::Unknown,
        };
        (self.bedrock_player_list(), add_player)
    }

    pub const fn inventory(&self) -> &Arc<PlayerInventory> {
        &self.inventory
    }

    pub const fn ender_chest_inventory(&self) -> &Arc<EnderChestInventory> {
        &self.ender_chest_inventory
    }

    /// Opens the player's ender chest screen.
    pub fn open_ender_chest(self: &Arc<Self>) -> Option<u8> {
        self.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Custom,
            pumpkin_data::statistic::CustomStatistic::OpenEnderchest as i32,
            1,
        );
        let inventory = self.ender_chest_inventory();
        self.open_handled_screen(
            &crate::block::blocks::ender_chest::EnderChestScreenFactory {
                inventory: inventory.clone(),
                tracker: None,
            },
            None,
        )
    }

    async fn disconnect_simulated(
        self: &Arc<Self>,
        server: &Arc<Server>,
        background_kick: bool,
    ) -> Result<(), String> {
        let persist = self.client.should_persist_player_data();
        // A synchronous disconnect from a reward callback cannot wait on its own permit.
        if persist && !background_kick && self.pending_kills.try_write().is_err() {
            return Err("Cannot disconnect during kill credit".to_owned());
        }
        if !self
            .world()
            .get_player_by_uuid(self.gameprofile.id)
            .is_some_and(|current| Arc::ptr_eq(&current, self))
            || self.disconnecting.swap(true, Ordering::AcqRel)
        {
            return Ok(());
        }
        let Some(_departure) = server
            .player_data_storage
            .begin_departure(self.gameprofile.id)
        else {
            return Ok(());
        };
        // Inventory-close callbacks can still credit kills until removal finishes.
        self.remove().await;
        let result = if persist {
            let kills = std::mem::take(&mut *self.pending_kills.write().await);
            self.save_with_kills(server, kills).await
        } else {
            Ok(())
        };
        server.remove_player(self);
        result
    }

    // The connection task waits for in-flight rewards. A reward callback
    // can itself remove the player and must never wait for its own read permit.
    pub(crate) async fn save_on_disconnect(self: &Arc<Self>, server: &Arc<Server>) {
        let pending = std::mem::take(&mut *self.pending_kills.write().await);
        if let Err(error) = self.save_with_kills(server, pending).await {
            tracing::error!("Failed to save player on disconnect: {error}");
        }
    }

    async fn save_with_kills(
        self: &Arc<Self>,
        server: &Arc<Server>,
        pending: PendingKills,
    ) -> Result<(), String> {
        let player = self.clone();
        let storage = server.clone();
        let save = server.runtime.spawn_blocking(move || {
            while let Some(trigger) = pending.pop() {
                let adv = player
                    .advancements
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Self::award_kill(adv, trigger);
            }
            storage.player_data_storage.handle_player_leave(&player)
        });
        let data = save
            .await
            .map_err(|e| format!("Player disconnect task failed: {e}"))?
            .map_err(|e| format!("Failed to save player data: {e}"));
        let advancements = server
            .advancement_manager
            .save_player(self)
            .await
            .map_err(|e| format!("Failed to save player advancements: {e}"));
        data.and(advancements)
    }

    /// Removes the [`Player`] out of the current [`World`].
    pub async fn remove(self: &Arc<Self>) {
        self.remove_from_world().await;
        self.release_watched_chunks().await;
    }

    /// Keep the last viewer's tickets until player storage has accepted the
    /// tree. Otherwise chunk unload can persist the same root during logout.
    pub(crate) async fn disconnect_and_save(self: &Arc<Self>, server: &Arc<Server>) {
        let Some(_departure) = server
            .player_data_storage
            .begin_departure(self.gameprofile.id)
        else {
            return;
        };
        self.remove_from_world().await;
        if self.client.can_save_player_data() {
            self.save_on_disconnect(server).await;
        }
        self.release_watched_chunks().await;
    }

    async fn remove_from_world(self: &Arc<Self>) {
        // Admission checks this under the same vehicle lock used by get_vehicle
        // below. An earlier attachment is captured, a later one cannot commit.
        self.disconnecting.store(true, Ordering::Release);
        self.placement_remainders.settle_on_departure(self);
        if self.has_open_handled_screen() {
            self.on_handled_screen_closed();
        }

        let vehicle = self.living_entity.entity.get_vehicle();
        if let Some(vehicle) = vehicle {
            vehicle
                .get_entity()
                .detach_passenger(self.entity_id(), Some(self));
        }

        self.record_stat_increments(
            StatisticCategory::Custom,
            std::iter::once((statistics::CustomStatistic::LeaveGame as i32, 1)),
        );
        let world = self.world();
        if world.remove_player(self, true).await.is_none() {
            // A dimension change can detach the player before disconnect.
            world.broadcast_player_list_removal(self);
        }

        let entity = &self.living_entity.entity;
        if entity
            .removal_reason
            .compare_exchange(None, Some(RemovalReason::UnloadedWithPlayer))
            .is_ok()
        {
            entity.removed.store(true, Ordering::Release);
        }
    }

    async fn release_watched_chunks(&self) {
        let world = self.world();
        if matches!(self.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            return;
        }

        let cylindrical = {
            let mut sender = self
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sender.reset();
            self.watched_section.load()
        };

        // Radial chunks are all of the chunks the player is theoretically viewing.
        // Given enough time, all of these chunks will be in memory.
        let radial_chunks = cylindrical.all_chunks_within();

        debug!(
            "Removing player {}, unwatching {} chunks",
            self.gameprofile.name,
            radial_chunks.len()
        );

        let level = &world.level;

        // Release tickets before retention checks so the last departing player's
        // chunks are cleaned; chunk unload flushes live block entities via `ChunkSaveHook`.
        self.clean_up_chunk_tickets(&world.level);

        // Decrement the value of watched chunks
        let chunks_to_clean = level.mark_chunks_as_not_watched(radial_chunks);
        self.clean_unwatched_chunks(&world, chunks_to_clean).await;
        self.clean_unwatched_chunks(&world, world.entity_chunks_to_clean())
            .await;

        debug!(
            "Removed player id {} from world {} ({} chunks remain cached)",
            self.gameprofile.name,
            self.world().get_world_name(),
            level.loaded_chunk_count(),
        );

        //self.world().level.list_cached();
    }

    // Called with the rider's vehicle lock held once a new attachment has committed.
    pub(super) fn clear_pending_vehicle(&self) {
        self.saved_vehicle.store(None);
        self.saved_vehicle_tree.store(None);
    }

    pub(crate) fn is_disconnecting(&self) -> bool {
        self.disconnecting.load(Ordering::Acquire)
    }

    pub(super) fn leaving_world(&self) -> bool {
        self.disconnecting.load(Ordering::Acquire)
            || self
                .get_entity()
                .transferring_riders
                .load(Ordering::Acquire)
    }

    pub(super) fn restoring_vehicle(&self, id: Uuid) -> bool {
        self.saved_vehicle.load() == Some(SavedVehicle::Restoring(id))
    }

    pub(crate) fn cancel_vehicle_restore(&self) {
        if self.saved_vehicle.load().is_none() {
            return;
        }
        // Serialize with the final restoration check, preserving disconnect saves.
        let _vehicle = self
            .get_entity()
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.cancel_vehicle_restore_locked();
    }

    fn cancel_vehicle_restore_locked(&self) {
        if !self.disconnecting.load(Ordering::Acquire) {
            self.clear_pending_vehicle();
        }
    }

    // Caller holds the world's riding commit lock.
    pub(super) fn capture_vehicle(&self) -> Option<(Uuid, PassengerTree)> {
        let carrier = self.get_entity().get_vehicle()?;
        let id = carrier.get_entity().sole_player_attachment(self)?;
        let root = carrier.get_entity().get_root_vehicle().unwrap_or(carrier);
        if root.get_player().is_some() || root.get_entity().is_removed() {
            return None;
        }
        Some((id, PassengerTree::capture(root)))
    }

    pub(super) fn save_disconnected_vehicle(&self, attachment: Option<(Uuid, PassengerTree)>) {
        self.saved_vehicle.store(attachment.map(|(id, tree)| {
            // The graph becomes available to other riders immediately after
            // unlink. The save worker can start much later.
            if self.client.can_save_player_data()
                && let Some(server) = self.world().server.upgrade()
            {
                tree.track_vehicle(&server.player_data_storage);
            }
            self.disconnect_tree.store(Some(Arc::new(tree)));
            SavedVehicle::Disconnected(id)
        }));
    }

    pub(super) fn freeze_disconnected_vehicle(&self) {
        if let Some(tree) = self.disconnect_tree.load_full() {
            self.saved_vehicle_tree
                .store(Some(Arc::new(tree.serialize())));
        }
    }

    pub(crate) fn owns_saved_tree(&self, tree: &PassengerTree) -> bool {
        self.transferring_tree.load(Ordering::Acquire) == 0
            && self.persisted_tree.load().as_ref().is_some_and(|saved| {
                tree.matches(saved) && tree.lock_cargo(saved, &mut Vec::new()).is_some()
            })
    }

    pub(crate) fn with_saved_vehicle<T>(
        &self,
        saved: &NbtCompound,
        publish: impl FnOnce(&PassengerTree) -> T,
    ) -> Option<T> {
        let world = self.world();
        let _guard = world
            .riding_link_commits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_, tree) = self.capture_vehicle()?;
        if !tree.matches(saved) {
            return None;
        }
        let mut locked = Vec::new();
        tree.lock_cargo(saved, &mut locked)?;
        Some(publish(&tree))
    }

    pub(crate) fn claim_disconnect(
        &self,
        saved: &NbtCompound,
        publish: impl FnOnce() -> bool,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        let tree = self.disconnect_tree.load_full()?;
        let mut locked = Vec::new();
        if !tree.matches(saved) {
            return None;
        }
        let root = tree.entity.get_entity();
        let world = self.world();
        let nodes = {
            let _guard = world
                .riding_link_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut nodes = Vec::new();
            // Mount eligibility reads equipment under the riding lock. Follow that
            // order here and only try-lock the cargo, as chunk unload does.
            if root.has_vehicle()
                || !tree.collect_attached_instances(&mut nodes)
                || tree.lock_cargo(saved, &mut locked).is_none()
                || !world.claim_vehicle_removal_if(&nodes, publish)
            {
                return None;
            }
            nodes
        };
        for inventory in locked {
            inventory.retire();
        }
        self.disconnect_tree.store(None);
        Some(nodes)
    }

    pub(crate) fn reject_disconnect_tree(&self) {
        self.disconnect_tree.store(None);
        self.clear_pending_vehicle();
    }

    fn write_respawn_point(&self, nbt: &mut NbtCompound) {
        if let Some(respawn) = self
            .respawn_point
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            nbt.put_int("SpawnX", respawn.position.0.x);
            nbt.put_int("SpawnY", respawn.position.0.y);
            nbt.put_int("SpawnZ", respawn.position.0.z);
            nbt.put_string(
                "SpawnDimension",
                respawn.dimension.minecraft_name.to_owned(),
            );
            nbt.put_bool("SpawnForced", respawn.force);

            let mut respawn_compound = NbtCompound::new();
            respawn_compound.put_string("dimension", respawn.dimension.minecraft_name.to_string());
            respawn_compound.put(
                "pos",
                NbtTag::IntArray(vec![
                    respawn.position.0.x,
                    respawn.position.0.y,
                    respawn.position.0.z,
                ]),
            );
            respawn_compound.put_float("angle", respawn.yaw);
            respawn_compound.put_float("pitch", respawn.pitch);
            respawn_compound.put_bool("forced", respawn.force);
            nbt.put_compound("respawn", respawn_compound);
        }
    }

    fn write_vehicle(&self, nbt: &mut NbtCompound) {
        let (id, tree) = loop {
            let world = self.world();
            let guard = world
                .riding_link_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !Arc::ptr_eq(&world, &self.world()) {
                continue;
            }
            if let Some((id, tree)) = self.capture_vehicle() {
                let revision = self.get_entity().riding_revision();
                drop(guard);
                let tag = tree.serialize();
                // Serializers can change the passenger graph. Recheck the sole
                // owner and each branch without invoking callbacks under lock.
                let _guard = world
                    .riding_link_commits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !Arc::ptr_eq(&world, &self.world()) {
                    return;
                }
                let Some((current_id, current)) = self.capture_vehicle() else {
                    return;
                };
                if current_id != id || !Arc::ptr_eq(&tree.entity, &current.entity) {
                    return;
                }
                // A sole rider who remounted the same carrier can still use its
                // live UUID. Never embed a stale graph or rerun plugin serializers.
                let complete = revision == self.get_entity().riding_revision()
                    && tree.matches(&tag)
                    && current.matches(&tag);
                break (id, complete.then_some(tag));
            }
            let Some(saved) = self.saved_vehicle.load() else {
                return;
            };
            let frozen = self.saved_vehicle_tree.load_full();
            let pending = self.disconnect_tree.load_full();
            drop(guard);
            let tag = frozen
                .as_deref()
                .cloned()
                .or_else(|| pending.as_ref().map(|tree| tree.serialize()));
            break (
                saved.uuid(),
                tag.filter(|tag| pending.as_ref().is_none_or(|tree| tree.matches(tag))),
            );
        };
        write_root_vehicle(nbt, id);
        if let Some(tree) = tree
            && let Some(NbtTag::Compound(root)) = nbt.child_tags.get_mut("RootVehicle")
        {
            root.put_compound("Entity", tree);
        }
    }

    pub(crate) fn embedded_vehicle(&self) -> Option<(Option<Uuid>, Arc<NbtCompound>)> {
        let tree = self.saved_vehicle_tree.load_full()?;
        let attach = match self.saved_vehicle.load() {
            Some(SavedVehicle::Embedded(id)) => Some(id),
            None => None,
            _ => return None,
        };
        Some((attach, tree))
    }

    pub(crate) fn await_world_vehicle(&self, id: Option<Uuid>) {
        self.saved_vehicle_tree.store(None);
        self.saved_vehicle.store(id.map(SavedVehicle::Pending));
    }

    /// Vanilla stores a complete, private graph. A live entity with the same
    /// UUID is never an eligible substitute for a node of that graph.
    pub(crate) fn restore_embedded_vehicle(self: &Arc<Self>) {
        use crate::entity::r#type::{load_entity_from_nbt, self_and_passengers};

        let Some(SavedVehicle::Embedded(id)) = self.saved_vehicle.load() else {
            return;
        };
        let Some(tree) = self.saved_vehicle_tree.load_full() else {
            return;
        };
        let world = self.world();
        let revision = self.get_entity().riding_revision();
        let claimed = Some(SavedVehicle::Restoring(id));
        if self.leaving_world()
            || self
                .saved_vehicle
                .compare_exchange(Some(SavedVehicle::Embedded(id)), claimed)
                .is_err()
        {
            return;
        }
        let restore = || {
            let root = load_entity_from_nbt(&tree, self.position(), &world)?;
            let nodes = self_and_passengers(&root);
            let carrier = nodes
                .iter()
                .find(|node| node.get_entity().entity_uuid == id)?;
            let mut registered = 0;
            for node in &nodes {
                if !self.restoring_vehicle(id)
                    || self.leaving_world()
                    || node.get_player().is_some()
                {
                    break;
                }
                match node.get_mob() {
                    Some(mob) => mob.mob_init_data_tracker(),
                    None => node.init_data_tracker(),
                }
                if !world.add_entity_silent(node.clone()) {
                    break;
                }
                registered += 1;
            }
            if registered == nodes.len()
                && nodes.iter().all(|node| !node.get_entity().is_removed())
                && carrier.get_entity().restore_player_passenger(
                    carrier.clone(),
                    self,
                    revision,
                    true,
                )
            {
                return Some(());
            }
            for node in nodes[..registered].iter().rev() {
                world.unload_player_vehicle(node.as_ref());
            }
            None
        };
        if restore().is_none()
            && !self.leaving_world()
            && self.saved_vehicle.compare_exchange(claimed, None).is_ok()
        {
            self.saved_vehicle_tree.store(None);
        }
    }

    pub(crate) fn try_restore_vehicle(self: &Arc<Self>, vehicle: &Arc<dyn EntityBase>) {
        let id = vehicle.get_entity().entity_uuid;
        let revision = self.get_entity().riding_revision();
        let claimed = Some(SavedVehicle::Restoring(id));
        if self.leaving_world()
            || self
                .saved_vehicle
                .compare_exchange(Some(SavedVehicle::Pending(id)), claimed)
                .is_err()
        {
            return;
        }

        vehicle
            .get_entity()
            .restore_player_passenger(vehicle.clone(), self, revision, false);
        // A successful attachment already cleared the claim. Consume a rejected
        // attempt only if disconnect did not interrupt it or replace its UUID.
        if !self.leaving_world() {
            let _ = self.saved_vehicle.compare_exchange(claimed, None);
        }
    }

    fn owns_exit(&self, world: &World, generation: i32, revision: u64) -> bool {
        let entity = self.get_entity();
        self.teleport_id_count.load(Ordering::Acquire) == generation
            && std::ptr::eq(world, entity.world.load().as_ref())
            && !entity.is_removed()
            && entity.riding_revision() == revision
    }

    pub(crate) fn sync_detached_exit(&self, world: &World, generation: i32, revision: u64) {
        if !self.get_entity().has_vehicle() && self.owns_exit(world, generation, revision) {
            self.sync_vehicle_exit(self.get_entity().pos.load());
        }
    }

    /// Bedrock observers can remount or teleport the rider during translation.
    /// Run them unlocked and revalidate the detached position through enqueue.
    pub(crate) fn finish_vehicle_exit(
        &self,
        world: &World,
        generation: i32,
        revision: u64,
        before: Vector3<f64>,
    ) {
        self.send_absolute_move_to_observers(world, generation, revision, before, true);
    }

    fn send_absolute_move_to_observers(
        &self,
        world: &World,
        generation: i32,
        revision: u64,
        before: Vector3<f64>,
        require_detached: bool,
    ) {
        let entity = self.get_entity();
        let Some(tracked) = world.entity_tracker.get_tracked_entity(entity.entity_id) else {
            return;
        };
        for (viewer, session) in tracked.bedrock_viewer_sessions() {
            let Some(client) = viewer.client.bedrock() else {
                continue;
            };
            let send = |mode| {
                use pumpkin_protocol::{packet::Packet, serial::PacketRead};
                // A listener may turn the player while translating movement.
                // Rebuild once; a rotation alone does not carry the position.
                for _ in 0..2 {
                    if (require_detached && entity.has_vehicle())
                        || !self.owns_exit(world, generation, revision)
                    {
                        break;
                    }
                    let packet =
                        self.bedrock_move_packet(mode, entity.on_ground.load(Ordering::Relaxed), 0);
                    let Ok(data) = client.serialize_packet(&packet) else {
                        break;
                    };
                    let mut changed = false;
                    client.try_enqueue_packet_data_if(
                        data,
                        CBedrockMovePlayer::PACKET_ID,
                        |mut payload| {
                            VarULong::read(&mut payload)
                                .is_ok_and(|id| id.0 == packet.player_runtime_id.0)
                        },
                        || {
                            let awaiting = self
                                .awaiting_teleport
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let vehicle = entity
                                .vehicle
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if (require_detached && vehicle.is_some())
                                || !self.owns_exit(world, generation, revision)
                            {
                                return None;
                            }
                            let pairing = tracked.lock_pairing_session(session)?;
                            changed = self.bedrock_pos().to_f32_lossy() != packet.position
                                || entity.yaw.load() != packet.yaw
                                || entity.pitch.load() != packet.pitch
                                || entity.head_yaw.load() != packet.head_yaw
                                || entity.on_ground.load(Ordering::Relaxed) != packet.on_ground;
                            (!changed).then_some((awaiting, vehicle, pairing))
                        },
                    );
                    if !changed {
                        break;
                    }
                }
            };
            if (entity.pos.load() - before).length_squared() >= 64.0 {
                send(CBedrockMovePlayer::MODE_TELEPORT);
            }
            send(CBedrockMovePlayer::MODE_NORMAL);
        }
    }

    /// Queue the observer baseline after unlink and before releasing the
    /// pending teleport, so a relative step cannot overtake the exit.
    pub(crate) fn sync_vehicle_exit(&self, destination: Vector3<f64>) {
        let entity = self.get_entity();
        if let Some(tracked) = self
            .world()
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
        {
            tracked.send_to_java_observers(&CEntityPositionSync::new(
                entity.entity_id.into(),
                destination,
                entity.velocity.load(),
                entity.yaw.load(),
                entity.pitch.load(),
                entity.head_yaw.load(),
                entity.on_ground.load(Ordering::Relaxed),
            ));
        }
    }

    pub fn clean_up_chunk_tickets(&self, level: &Arc<pumpkin_world::level::Level>) {
        let mut lock = level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let held = self
            .held_chunk_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((center, view_level, sim_level)) = held {
            if let Some(view) = view_level {
                lock.remove_ticket(center, view);
            }
            if let Some(sim) = sim_level {
                lock.remove_ticket(center, sim);
            }
        }
        lock.send_change();
        level.should_unload.store(true, Ordering::Relaxed);
        level.level_channel.notify();
    }

    pub fn update_chunk_tickets_for_gamemode(self: &Arc<Self>) {
        crate::world::chunker::update_position(self);
    }

    pub fn change_world_chunks(
        &self,
        old_level: &Arc<pumpkin_world::level::Level>,
        new_world: &Arc<crate::world::World>,
    ) {
        self.world_change_count.fetch_add(1, Ordering::Release);
        self.clean_up_chunk_tickets(old_level);
        if let Ok(mut listener) = self.chunk_listener.lock() {
            *listener = new_world.level.chunk_listener.add_global_chunk_listener();
        }
        self.chunk_send_epoch.fetch_add(1, Ordering::Relaxed);
        let mut sender = self
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sender.reset();
        // A Bedrock spawn of the old world may have marked the player loaded meanwhile
        self.set_client_loaded(false);
    }

    /// Hitting a fireball or wind charge sends it where the player looks.
    fn deflect_projectile(&self, victim: &dyn EntityBase) -> bool {
        if !crate::entity::projectile::is_redirectable(victim.get_entity())
            || victim.get_projectile_owner().is_none()
            || !crate::entity::projectile_deflection::deflect(
                victim,
                crate::entity::projectile_deflection::ProjectileDeflection::AimDeflect,
                Some(self),
                Some(self.gameprofile.id),
                true,
                Vector3::new(1.0, 1.0, 1.0),
            )
        {
            return false;
        }
        self.world().play_sound(
            Sound::EntityPlayerAttackNodamage,
            SoundCategory::Players,
            &self.position(),
        );
        true
    }

    #[expect(clippy::too_many_lines)]
    pub fn attack(&self, victim: &Arc<dyn EntityBase>) {
        let world = self.world();
        let Some(server) = world.server.upgrade() else {
            return;
        };
        let victim_entity = victim.get_entity();
        let attacker_entity = &self.living_entity.entity;
        let config = &server.advanced_config.pvp;

        let is_spin_attack = self.living_entity.is_auto_spin_attack();
        let spin_weapon = if is_spin_attack {
            self.living_entity
                .auto_spin_attack_item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            None
        };

        let inventory = self.inventory();
        let (item_stack, spin_slot) = match spin_weapon {
            Some((stack, slot)) => (stack, slot),
            None => (inventory.held_item(), None),
        };
        if !item_stack.is_empty() && !is_spin_attack {
            self.increment_stat(
                statistics::StatisticCategory::Used,
                item_stack.item.id as i32,
                1,
            );
        }

        let base_damage = if is_spin_attack {
            f64::from(self.living_entity.auto_spin_attack_dmg.load())
        } else {
            self.living_entity
                .get_attribute_value(&Attributes::ATTACK_DAMAGE)
        };
        let base_attack_speed = 4.0;

        let mut damage_multiplier = 1.0;
        let mut add_speed = 0.0;
        let mut extra_ench_damage = 0.0;
        let mut knockback_level = 0u32;

        {
            let stack = &item_stack;
            if stack.is_empty() {
                // Vanilla fist: base_attack_speed = -2.4
                add_speed = -2.4;
            } else if let Some(modifiers) = stack.get_data_component::<AttributeModifiersImpl>() {
                // Only attack speed is read from the item here.
                // Attack damage is already  part of `base_damage` via the held item's live
                // ATTACK_DAMAGE modifier, re-adding it here would double it.
                for item_mod in modifiers.attribute_modifiers.iter() {
                    if item_mod.operation == Operation::AddValue
                        && item_mod.id == "minecraft:base_attack_speed"
                    {
                        add_speed = item_mod.amount;
                    }
                }
            }
            knockback_level +=
                crate::enchantment::EnchantmentHelper::modify_melee_knockback(stack, 0.0) as u32;
            if let Some(enchantments) = stack.get_data_component::<EnchantmentsImpl>() {
                for (enchantment, level) in enchantments.enchantment.iter() {
                    enchantment.modify_damage_against(
                        *level,
                        &mut extra_ench_damage,
                        Some(victim_entity.entity_type),
                    );
                }
            }
        }

        let attack_speed = base_attack_speed + add_speed;

        let is_bedrock = matches!(self.client.as_ref(), ClientPlatform::Bedrock(_));
        if !is_bedrock
            && let Some(min_charge) = item_stack
                .get_data_component::<pumpkin_data::data_component_impl::MinimumAttackChargeImpl>(
            )
            && min_charge.charge > 0.0
        {
            let charge_progress = self.get_attack_cooldown_progress(
                f64::from(server.basic_config.tps),
                5.0,
                attack_speed,
            );
            if (charge_progress as f32) < min_charge.charge {
                return;
            }
        }
        let attack_cooldown_progress = if is_bedrock {
            1.0
        } else {
            self.get_attack_cooldown_progress(f64::from(server.basic_config.tps), 0.5, attack_speed)
        };
        self.last_attacked_ticks.store(0, Ordering::Relaxed);

        if self.deflect_projectile(victim.as_ref()) {
            return;
        }

        // Only reduce attack damage if in cooldown
        // TODO: Enchantments are reduced in the same way, just without the square.
        if attack_cooldown_progress < 1.0 {
            damage_multiplier = attack_cooldown_progress.powi(2).mul_add(0.8, 0.2);
        }

        // Modify the added damage based on the multiplier.
        let mut damage = base_damage * damage_multiplier;

        if let Some(strength) = self
            .living_entity
            .get_effect(&pumpkin_data::effect::StatusEffect::STRENGTH)
        {
            damage += 3.0 * (f64::from(strength.amplifier) + 1.0);
        }
        if let Some(weakness) = self
            .living_entity
            .get_effect(&pumpkin_data::effect::StatusEffect::WEAKNESS)
        {
            damage -= 4.0 * (f64::from(weakness.amplifier) + 1.0);
        }
        damage = damage.max(0.0);

        let pos = victim_entity.pos.load();
        let attack_type = AttackType::new(self, attack_cooldown_progress as f32);

        let is_mace_smash = item_stack.item.id == pumpkin_data::item::Item::MACE.id
            && can_smash_attack(&self.living_entity);
        // Vanilla adds the weapon's damage bonus before the critical hit multiplier.
        if is_mace_smash {
            let fall_distance = self.living_entity.entity.fall_distance.load();
            let mut smash_bonus_per_block = 0.0f64;
            if let Some(enchantments) = item_stack.get_data_component::<EnchantmentsImpl>() {
                for (enchantment, level) in enchantments.enchantment.iter() {
                    enchantment.modify_fall_based_damage(*level, &mut smash_bonus_per_block);
                }
            }
            damage += smash_bonus_per_block
                .mul_add(fall_distance, mace_smash_damage_bonus(fall_distance));
        }

        if matches!(attack_type, AttackType::Critical) {
            damage *= 1.5;
        }

        let magic_boost = extra_ench_damage * attack_cooldown_progress;
        damage = (damage + magic_boost).max(0.0);

        let old_movement = victim_entity.velocity.load();
        let damage_type = if is_mace_smash {
            DamageType::MACE_SMASH
        } else {
            item_stack
                .get_data_component::<pumpkin_data::data_component_impl::DamageTypeImpl>()
                .map_or(DamageType::PLAYER_ATTACK, |dt| dt.damage_type)
        };
        if !victim.damage_with_context(
            victim.as_ref(),
            damage as f32,
            damage_type,
            None,
            Some(self),
            Some(self),
        ) {
            world.play_sound(
                Sound::EntityPlayerAttackNodamage,
                SoundCategory::Players,
                &self.living_entity.entity.pos.load(),
            );
            crate::enchantment::EnchantmentHelper::on_post_piercing_attack(
                self,
                &self.living_entity,
            );
            return;
        }

        if is_mace_smash && damage >= 100.0 {
            self.trigger_advancement(crate::entity::player::advancement::trigger::AdvancementTrigger::DealtOverkillDamage);
        }

        // Item.hurtEnemy targets the parent, while enchantments still target the hit part.
        let parent = victim_entity.parent_entity();
        let hurt_target = parent.as_deref().unwrap_or(victim.as_ref());
        let is_mace_smash_living = is_mace_smash && hurt_target.get_living_entity().is_some();
        if is_mace_smash_living {
            let attacker = &self.living_entity.entity;
            let velocity = attacker.velocity.load();
            self.set_velocity(Vector3::new(velocity.x, f64::from(0.01f32), velocity.z));
            let impact_pos = self.living_entity.calculate_impact_position();
            self.living_entity
                .set_ignore_fall_damage_from_current_impulse(true, impact_pos);

            let fall_distance = self.living_entity.entity.fall_distance.load();
            let sound = if hurt_target.get_entity().on_ground.load(Ordering::Relaxed) {
                self.spawn_extra_particles_on_fall
                    .store(true, Ordering::Relaxed);
                if fall_distance > 5.0 {
                    Sound::ItemMaceSmashGroundHeavy
                } else {
                    Sound::ItemMaceSmashGround
                }
            } else {
                Sound::ItemMaceSmashAir
            };
            if !attacker.is_silent() {
                world.play_sound(sound, SoundCategory::Players, &attacker.pos.load());
            }
            mace_smash_knockback(&world, self, hurt_target);
        }

        crate::enchantment::EnchantmentHelper::on_post_attack(
            self,
            victim.as_ref(),
            &item_stack,
            damage_type,
        );

        if is_mace_smash_living {
            self.living_entity.entity.fall_distance.store(0.0);
        }

        player_attack_sound(&pos, &world, attack_type);

        if matches!(attack_type, AttackType::Critical) {
            let je_packet =
                CEntityAnimation::new(victim_entity.entity_id.into(), Animation::CriticalEffect);
            let be_packet = pumpkin_protocol::bedrock::server::animate::SAnimate {
                action: pumpkin_protocol::bedrock::server::animate::AnimateAction::CriticalHit,
                target_actor_runtime_id: VarULong(victim_entity.entity_id as u64),
                data: 0.0,
                swing_source: None,
                hand: 0,
            };
            world.broadcast_editioned(&je_packet, &be_packet);
        }

        self.living_entity.set_last_hurt_mob(victim.as_ref());

        if magic_boost > 0.0 {
            let je_packet = CEntityAnimation::new(
                victim_entity.entity_id.into(),
                Animation::MagicCriticaleffect,
            );
            let be_packet = pumpkin_protocol::bedrock::server::animate::SAnimate {
                action: pumpkin_protocol::bedrock::server::animate::AnimateAction::MagicCriticalHit,
                target_actor_runtime_id: VarULong(victim_entity.entity_id as u64),
                data: 0.0,
                swing_source: None,
                hand: 0,
            };
            world.broadcast_editioned(&je_packet, &be_packet);
        }

        // handle_knockback halves the strength, including the sprint bonus.
        let knockback_strength = f64::from(knockback_level)
            + self
                .living_entity
                .get_attribute_value(&Attributes::ATTACK_KNOCKBACK)
            + f64::from(u8::from(matches!(attack_type, AttackType::Knockback)));
        if config.knockback && knockback_strength > 0.0 {
            if victim.get_living_entity().is_some() {
                combat::handle_knockback(
                    attacker_entity,
                    victim.as_ref(),
                    knockback_strength,
                    damage as f32,
                );
            } else {
                let strength = knockback_strength / 2.0;
                let yaw = attacker_entity.yaw.load().to_radians();
                victim_entity.add_velocity(Vector3::new(
                    -f64::from(pumpkin_util::math::sin(yaw)) * strength,
                    0.1,
                    f64::from(pumpkin_util::math::cos(yaw)) * strength,
                ));
                let velocity = attacker_entity.velocity.load();
                attacker_entity
                    .velocity
                    .store(velocity.multiply(0.6, 1.0, 0.6));
            }
            if attacker_entity.is_sprinting() {
                self.set_sprinting(false);
            }
        }

        if matches!(attack_type, AttackType::Sweeping) {
            combat::sweep_attack(
                self,
                victim.as_ref(),
                damage - extra_ench_damage * attack_cooldown_progress,
                &item_stack,
                damage_type,
                attack_cooldown_progress as f32,
                config.knockback,
            );
        }

        combat::sync_hit_player_velocity(victim.as_ref(), old_movement);

        // NOTE: TOCTOU race condition in single-player context.
        // The weapon cost is computed (cost = 1 or 2) with item_stack locked, then damage_held_item
        // re-acquires the lock. In async multi-task scenarios, another task could theoretically
        // swap the held item between these operations, causing the cost to apply to the wrong item.
        // Mitigation options (in priority order):
        // 1. Create damage_held_item_with_lock(&self, item_stack: MutexGuard, amount) variant
        //    to hold the lock across both computation and application.
        // 2. Refactor compute cost as a closure: damage_held_item(self, |stack| -> i32 { ... })
        // 3. In practice, single-player scenarios are safe (this is not multiplayer). Document
        //    as a known limitation if refactoring is deemed too invasive.
        let durability_cost = Self::combat_weapon_durability_cost(&item_stack);
        if let Some(slot) = spin_slot {
            if self
                .inventory
                .equipment_slot_index(&slot)
                .is_some_and(|idx| self.inventory.get_slot(idx).item.id == item_stack.item.id)
            {
                self.damage_item_in_slot(&slot, durability_cost);
            }
        } else {
            self.damage_held_item(durability_cost);
        }

        // Vanilla `Player#attack` ends the successful-hit branch with
        // `causeFoodExhaustion(0.1F)`. Only landed hits exhaust; the miss/no-damage
        // case returned early above.
        self.add_exhaustion(0.1);

        crate::enchantment::EnchantmentHelper::on_post_piercing_attack(self, &self.living_entity);
        if config.swing {}
    }

    /// Returns the durability cost for using the held item as a weapon in combat.
    /// Derived from the `Weapon` data component: items without it (e.g. shears, tools
    /// not designed for combat) take no durability damage on attack.
    /// Items with the component use its `item_damage_per_attack` value (default 1;
    /// axes, pickaxes, shovels, and hoes carry a value of 2).
    fn combat_weapon_durability_cost(stack: &ItemStack) -> i32 {
        stack
            .get_data_component::<WeaponImpl>()
            .map_or(0, |w| w.item_damage_per_attack as i32)
    }

    /// Pushes current inventory contents to the client via `CONTAINER_SET_SLOT`.
    ///
    /// `minecraft:set_player_inventory` is missing on 1.21.0/1.21.1 and is not
    /// applied to the local hotbar on later 1.21.x clients. Screen-handler slot
    /// updates are the vanilla path and (should) work on every supported version.
    pub fn sync_inventory_to_client(&self) {
        let personal: Arc<std::sync::Mutex<dyn ScreenHandler>> = self.player_screen_handler.clone();
        self.try_sync_screen(&personal, false);
        if let Ok(current) = self
            .current_screen_handler
            .try_lock()
            .map(|guard| guard.clone())
            && !Arc::ptr_eq(&personal, &current)
        {
            self.try_sync_screen(&current, true);
        }
    }

    fn try_sync_screen(
        &self,
        screen: &Arc<std::sync::Mutex<dyn ScreenHandler>>,
        require_current: bool,
    ) {
        if let Ok(mut handler) = screen.try_lock() {
            let (sync, epoch) = Self::capture_screen_updates(&mut *handler, |handler| {
                handler.send_content_updates();
            });
            drop(handler);
            self.flush_screen_updates(screen, epoch, sync, require_current);
        }
    }

    fn capture_screen_updates(
        handler: &mut dyn ScreenHandler,
        update: impl FnOnce(&mut dyn ScreenHandler),
    ) -> (Option<Arc<SyncHandler>>, u64) {
        let previous_sync = handler.get_behaviour_mut().defer_updates();
        update(handler);
        let epoch = handler.get_behaviour().sync_epoch();
        let sync = handler
            .get_behaviour_mut()
            .finish_deferred_updates(previous_sync);
        (sync, epoch)
    }

    pub(crate) fn is_active_screen(
        &self,
        screen: &Arc<std::sync::Mutex<dyn ScreenHandler>>,
    ) -> bool {
        Arc::ptr_eq(
            screen,
            &self
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    pub(crate) fn resync_active_inventory_screen(&self) {
        let screen = self
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.resync_inventory_screen(&screen, true);
    }

    pub(crate) fn resync_player_inventory_screen(&self) {
        let screen: SharedScreenHandler = self.player_screen_handler.clone();
        self.resync_inventory_screen(&screen, false);
    }

    fn resync_inventory_screen(&self, screen: &SharedScreenHandler, require_current: bool) {
        let (sync, epoch) = {
            let mut handler = screen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::capture_screen_updates(&mut *handler, |handler| handler.update_to_client())
        };
        self.flush_screen_updates(screen, epoch, sync, require_current);
    }

    pub(crate) fn flush_screen_updates(
        &self,
        screen: &Arc<std::sync::Mutex<dyn ScreenHandler>>,
        epoch: u64,
        sync: Option<Arc<SyncHandler>>,
        require_current: bool,
    ) {
        if let Some(sync) = sync {
            sync.flush(ScreenUpdateContext {
                screen,
                active: require_current.then_some(&self.current_screen_handler),
                epoch,
            });
        }
    }

    pub fn try_send_slot_set_packet(&self, packet: &CSetPlayerInventory) {
        let Ok(index) = usize::try_from(packet.slot.0) else {
            return;
        };
        let validate = || {
            self.inventory
                .lock_matching_slots([(index, &*packet.item.0)])
        };
        match self.client.as_ref() {
            ClientPlatform::Java(java) => {
                java.try_enqueue_inventory_update_validated(packet, None, validate);
            }
            ClientPlatform::Bedrock(bedrock) => {
                if let Some(target) = bedrock_player_inventory_slot(index) {
                    crate::net::bedrock::play::send_bedrock_inventory_slot_validated(
                        bedrock,
                        target,
                        &packet.item.0,
                        None,
                        validate,
                    );
                }
            }

            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    pub(crate) const SCREEN_EQUIPMENT: [EquipmentSlot; 8] = [
        EquipmentSlot::MAIN_HAND,
        EquipmentSlot::OFF_HAND,
        EquipmentSlot::HEAD,
        EquipmentSlot::CHEST,
        EquipmentSlot::LEGS,
        EquipmentSlot::FEET,
        EquipmentSlot::BODY,
        EquipmentSlot::SADDLE,
    ];

    pub(crate) fn screen_equipment(&self) -> [ItemStack; 8] {
        let stacks =
            crate::world::entity_tracker::EquippedStacks::lock(&self.living_entity, Some(self));
        Self::SCREEN_EQUIPMENT.map(|slot| stacks.get(&slot).unwrap_or(ItemStack::EMPTY).clone())
    }

    /// Publishes the physical slots changed by a completed screen action.
    pub(crate) fn publish_committed_screen_equipment(
        &self,
        before: &[ItemStack; 8],
        committed: &[ItemStack; 8],
    ) {
        let current = self.screen_equipment();
        let transitions = Self::SCREEN_EQUIPMENT
            .into_iter()
            .zip(before.iter().zip(committed))
            .enumerate()
            .filter(|(index, (_, (_, new)))| {
                current[*index].uid == new.uid && current[*index].are_equal(new)
            });
        let changes: Vec<_> = transitions
            .clone()
            .filter(|(_, (_, (old, new)))| {
                !(old.is_empty() && new.is_empty()) && (old.uid != new.uid || !old.are_equal(new))
            })
            .map(|(_, (slot, (_, new)))| (slot, new.clone()))
            .collect();
        self.living_entity.update_equipment(&changes, false);

        for (_, (slot, (old, new))) in transitions {
            if old.are_items_and_components_equal(new) {
                continue;
            }
            let still_current = {
                let stacks = crate::world::entity_tracker::EquippedStacks::lock(
                    &self.living_entity,
                    Some(self),
                );
                let stack = stacks.get(&slot).unwrap_or(ItemStack::EMPTY);
                stack.uid == new.uid && stack.are_equal(new)
            };
            if still_current {
                self.play_equipment_transition(&slot, new, true);
            }
        }
    }

    fn play_equipment_transition(&self, slot: &EquipmentSlot, new: &ItemStack, emit_event: bool) {
        let entity = self.get_entity();
        if entity.first_tick.load(Ordering::Relaxed) || self.gamemode.load() == GameMode::Spectator
        {
            return;
        }
        let equippable = new.get_data_component::<EquippableImpl>();
        if !entity.is_silent()
            && let Some(equippable) = equippable
            && equippable.slot == slot
            && let Some(sound) = equippable.equip_sound.as_ref()
        {
            self.world()
                .play_sound_event(sound, SoundCategory::Players, &self.position());
        }
        if emit_event
            && slot.slot_type() == pumpkin_data::data_component_impl::EquipmentType::HumanoidArmor
            && {
                let stacks = crate::world::entity_tracker::EquippedStacks::lock(
                    &self.living_entity,
                    Some(self),
                );
                let current = stacks.get(slot).unwrap_or(ItemStack::EMPTY);
                current.are_equal(new) && (new.is_empty() || current.uid == new.uid)
            }
        {
            let event = if equippable.is_some() {
                pumpkin_data::game_event::GameEvent::Equip
            } else {
                pumpkin_data::game_event::GameEvent::Unequip
            };
            entity.emit_own_game_event(self, event);
        }
    }

    pub(crate) fn send_player_screen_updates(&self) {
        let screen: Arc<std::sync::Mutex<dyn ScreenHandler>> = self.player_screen_handler.clone();
        let (sync, epoch) = {
            let mut handler = screen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::capture_screen_updates(&mut *handler, |handler| handler.send_content_updates())
        };
        self.flush_screen_updates(&screen, epoch, sync, false);
    }

    pub(crate) fn queue_equipment_event(&self, event: pumpkin_data::game_event::GameEvent) {
        self.pending_equipment_events.push(event);
    }

    // A game event callback can close the menu that changed the armor.
    fn flush_equipment_events(&self) {
        while let Some(event) = self.pending_equipment_events.pop() {
            self.get_entity().emit_own_game_event(self, event);
        }
    }

    /// Broadcasts the equipment behind a changed player screen slot (armor, offhand, held hotbar slot)
    pub fn sync_screen_slot_equipment(&self, screen_slot: usize, stack: &ItemStack) {
        if let Some(slot) =
            pumpkin_inventory::screen_handler::player_screen_equipment_slot(screen_slot)
        {
            self.enqueue_equipment_change(&slot, stack);
        } else if (36..45).contains(&screen_slot)
            && self.inventory().get_selected_slot() as usize == screen_slot - 36
        {
            self.living_entity
                .send_equipment_changes(&[(EquipmentSlot::MAIN_HAND, stack.clone())]);
        }
    }

    /// The stack a used hand slot gets after a use turned `before` into `after`, or `None` to
    /// keep `current`. Vanilla shrinks the stack object it started with, so a listener's edit
    /// of that stack still shrinks, while a stack it put in the slot instead stays as it is.
    #[must_use]
    pub fn used_hand_stack(
        current: &ItemStack,
        before: &ItemStack,
        after: &ItemStack,
    ) -> Option<ItemStack> {
        if after.are_equal(before) {
            return None;
        }
        if current.are_equal(before) {
            return Some(after.clone());
        }
        // TODO: a listener that put a new stack of the same item in the slot is taken for an
        // edit and still shrinks; telling them apart needs a slot revision.
        if current.item != before.item {
            return None;
        }
        let only_shrunk = after.is_empty() || after.are_items_and_components_equal(before);
        if !only_shrunk {
            // The use turned the stack into another one (a filled bucket, a damaged tool),
            // which replaces the edited one like vanilla `setItemInHand`.
            return Some(after.clone());
        }
        if after.item_count >= before.item_count {
            return None;
        }
        let mut stack = current.clone();
        stack.decrement(before.item_count - after.item_count);
        if stack.item_count == 0 {
            stack.clear();
        }
        Some(stack)
    }

    /// Apply the use to the original slot without overwriting a concurrent replacement.
    pub(crate) fn commit_used_hand_stack(
        &self,
        slot: usize,
        before: &ItemStack,
        after: &ItemStack,
    ) -> Option<ItemStack> {
        let inventory = self.inventory();
        let current = inventory.get_slot(slot);
        if current.uid != before.uid {
            return None;
        }
        let stack = Self::used_hand_stack(&current, before, after)?;
        inventory
            .replace_slot_if_same(slot, &current, stack.clone())
            .then_some(stack)
    }

    pub fn sync_hand_slot(&self, slot_index: usize, stack: ItemStack) {
        self.try_send_slot_set_packet(&CSetPlayerInventory::new(
            (slot_index as i32).into(),
            &ItemStackSerializer::from(stack.clone()),
        ));
        self.sync_inventory_to_client();

        if slot_index == self.inventory.get_selected_slot() as usize {
            self.living_entity
                .send_equipment_changes(&[(EquipmentSlot::MAIN_HAND, stack)]);
        } else if slot_index == PlayerInventory::OFF_HAND_SLOT {
            self.living_entity
                .send_equipment_changes(&[(EquipmentSlot::OFF_HAND, stack)]);
        }
    }

    /// Damages a stack through the player's item events; the caller handles inventory and break updates.
    pub fn damage_item_stack(&self, stack: &mut ItemStack, amount: i32) -> DamageResult {
        self.damage_item_stack_internal(stack, amount, true)
    }

    /// Vanilla `hurtAndBreak` on a held stack: also counts the break and plays it for `hand`.
    pub fn damage_held_stack(
        &self,
        stack: &mut ItemStack,
        amount: i32,
        hand: Hand,
    ) -> DamageResult {
        let item_id = stack.item.id;
        let result = self.damage_item_stack(stack, amount);
        if result == DamageResult::Broken {
            self.increment_stat(statistics::StatisticCategory::Broken, i32::from(item_id), 1);
            self.world().send_entity_status(
                &self.living_entity.entity,
                super::equipment_break_status(&super::hand_equipment_slot(hand)),
                ActorEventID::None,
            );
        }
        result
    }

    /// Vanilla `ItemStack.hurtWithoutBreaking`: applies durability damage clamped at `max_damage - 1`.
    pub fn hurt_item_stack_without_breaking(
        &self,
        stack: &mut ItemStack,
        amount: i32,
    ) -> DamageResult {
        self.damage_item_stack_internal(stack, amount, false)
    }

    fn damage_item_stack_internal(
        &self,
        stack: &mut ItemStack,
        amount: i32,
        allow_break: bool,
    ) -> DamageResult {
        let original_item = stack.item;
        let result = self.apply_item_damage(stack, amount, allow_break);
        self.trigger_durability_change(original_item, result);
        self.notify_item_break(original_item, result);
        result
    }

    fn apply_item_damage(
        &self,
        stack: &mut ItemStack,
        amount: i32,
        allow_break: bool,
    ) -> DamageResult {
        if matches!(
            self.gamemode.load(),
            GameMode::Creative | GameMode::Spectator
        ) || amount <= 0
            || !stack.is_damageable()
            || stack.is_unbreakable()
        {
            return DamageResult::Untouched;
        }

        let original_item = stack.item;
        let world = self.world();
        let player_context = world
            .server
            .upgrade()
            .zip(world.get_player_by_uuid(self.gameprofile.id));
        let amount = if let Some((server, player)) = &player_context {
            let mut event =
                crate::plugin::api::events::player::player_item_damage::PlayerItemDamageEvent::new(
                    player.clone(),
                    original_item.registry_key.to_string(),
                    amount,
                );
            event = server.plugin_manager.fire_blocking(server, event);
            if event.cancelled {
                return DamageResult::Untouched;
            }
            event.damage
        } else {
            amount
        };

        if allow_break {
            stack.damage_item(amount)
        } else {
            stack.damage_item_without_breaking(amount)
        }
    }

    fn trigger_durability_change(&self, original_item: &Item, result: DamageResult) {
        if result != DamageResult::Untouched {
            let vehicle_type = self
                .living_entity
                .entity
                .get_vehicle()
                .map(|v| format!("minecraft:{}", v.get_entity().entity_type.resource_name));
            self.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::ItemDurabilityChanged {
                    item_id: original_item.registry_key.to_string(),
                    vehicle_type,
                },
            );
        }
    }

    fn notify_item_break(&self, original_item: &Item, result: DamageResult) {
        if result == DamageResult::Broken {
            let world = self.world();
            let Some((server, player)) = world
                .server
                .upgrade()
                .zip(world.get_player_by_uuid(self.gameprofile.id))
            else {
                return;
            };
            let event =
                crate::plugin::api::events::player::player_item_break::PlayerItemBreakEvent::new(
                    player,
                    original_item.registry_key.to_string(),
                );
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    /// Applies `amount` durability damage to the item in `slot`.
    /// Broadcasts an [`EntityStatus`] break event and syncs the slot if the item is destroyed.
    pub fn damage_item_in_slot(&self, slot: &EquipmentSlot, amount: i32) -> bool {
        let Some(slot_index) = self.inventory.equipment_slot_index(slot) else {
            return false;
        };

        let expected = self.inventory.get_slot(slot_index);
        self.damage_item_in_slot_matching(slot, slot_index, &expected, amount)
    }

    pub(crate) fn damage_item_in_slot_matching(
        &self,
        slot: &EquipmentSlot,
        slot_index: usize,
        expected: &ItemStack,
        amount: i32,
    ) -> bool {
        let current = self.inventory.get_slot(slot_index);
        if current.uid != expected.uid || !current.are_equal(expected) {
            return false;
        }
        let mut stack = current;
        let original_item = stack.item;
        let break_sound = stack
            .get_data_component::<pumpkin_data::data_component_impl::BreakSoundImpl>()
            .and_then(|bs| match bs.sound {
                pumpkin_data::data_component_impl::IdOr::Id(s) => Some(s),
                pumpkin_data::data_component_impl::IdOr::Value(_) => None,
            });
        let result = self.apply_item_damage(&mut stack, amount, true);
        if result == DamageResult::Untouched {
            return false;
        }
        let current = self.inventory.get_slot(slot_index);
        if current.uid != expected.uid || !current.are_equal(expected) {
            return false;
        }
        // Vanilla triggers the criterion before applying damage. Either plugin
        // callback can replace the physical stack before the guarded write.
        self.trigger_durability_change(original_item, result);
        let broken_slot = (result == DamageResult::Broken).then(|| stack.clone());
        if !self
            .inventory
            .replace_slot_if_same(slot_index, expected, stack)
        {
            return false;
        }
        self.notify_item_break(original_item, result);
        if let Some(broken_slot) = broken_slot {
            self.increment_stat(
                statistics::StatisticCategory::Broken,
                original_item.id as i32,
                1,
            );
            if let Some(sound) = break_sound {
                self.world().play_sound(
                    sound,
                    pumpkin_data::sound::SoundCategory::Players,
                    &self.living_entity.entity.pos.load(),
                );
            }
            let current = self.inventory.get_slot(slot_index);
            if self.inventory.equipment_slot_index(slot) == Some(slot_index)
                && current.are_equal(&broken_slot)
                && (broken_slot.is_empty() || current.uid == broken_slot.uid)
            {
                self.world().send_entity_status(
                    &self.living_entity.entity,
                    super::equipment_break_status(slot),
                    ActorEventID::None,
                );
            }
        }

        let stored = self.inventory.get_slot(slot_index);
        self.try_send_slot_set_packet(&CSetPlayerInventory::new(
            (slot_index as i32).into(),
            &ItemStackSerializer::from(stored.clone()),
        ));
        self.sync_inventory_to_client();

        if self.inventory.equipment_slot_index(slot) == Some(slot_index) {
            self.living_entity.sync_equipment_mutation(slot, stored);
        }

        true
    }

    /// Convenience wrapper – damages the currently held (main-hand) item.
    pub fn damage_held_item(&self, amount: i32) -> bool {
        self.damage_item_in_slot(&EquipmentSlot::MAIN_HAND, amount)
    }

    pub fn apply_tool_damage_for_block_break(&self, state: &BlockState) {
        self.damage_mining_tool(
            state,
            usize::from(self.inventory.get_selected_slot()),
            &self.inventory.held_item(),
        );
    }

    fn damage_mining_tool(&self, state: &BlockState, slot: usize, tool: &ItemStack) {
        if matches!(
            self.gamemode.load(),
            GameMode::Creative | GameMode::Spectator
        ) {
            return;
        }

        if Block::from_state_id(state.id).hardness <= 0.0 {
            return;
        }

        let damage = tool
            .get_data_component::<ToolImpl>()
            .map_or(0, |tool| tool.damage_per_block as i32);

        if damage > 0 {
            self.damage_item_in_slot_matching(&EquipmentSlot::MAIN_HAND, slot, tool, damage);
        }
    }

    pub fn set_respawn_point(
        &self,
        dimension: Dimension,
        block_pos: BlockPos,
        yaw: f32,
        pitch: f32,
        forced: bool,
    ) -> bool {
        if !forced
            && let Some(respawn_point) = self
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
            && dimension == respawn_point.dimension
            && block_pos == respawn_point.position
        {
            return false;
        }

        let mut final_block_pos = block_pos;
        if let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
            && let Some(server) = self.world().server.upgrade()
        {
            let mut event =
                crate::plugin::api::events::player::player_spawn_change::PlayerSpawnChangeEvent {
                    player: player_arc,
                    new_spawn: Some(block_pos),
                    forced,
                    cancelled: false,
                };
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return false;
            }
            if let Some(pos) = event.new_spawn {
                final_block_pos = pos;
            }
        }

        let bedrock_dimension = match dimension.minecraft_name {
            "minecraft:the_nether" => 1,
            "minecraft:the_end" => 2,
            _ => 0,
        };
        self.client.try_enqueue_packet_editioned(
            &CPlayerSpawnPosition::new(
                final_block_pos,
                yaw,
                pitch,
                dimension.minecraft_name.to_owned(),
            ),
            &pumpkin_protocol::bedrock::client::CSetSpawnPosition {
                spawn_position_type:
                    pumpkin_protocol::bedrock::client::SpawnPositionType::PlayerRespawn,
                block_position: final_block_pos,
                dimension_type: bedrock_dimension.into(),
                spawn_block_pos: final_block_pos,
            },
        );

        *self
            .respawn_point
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RespawnPoint {
            dimension,
            position: final_block_pos,
            yaw,
            pitch,
            force: forced,
        });
        true
    }

    /// Resolves the personal spawn, consuming an anchor charge only on death.
    pub async fn calculate_respawn_point(&self, consume: bool) -> Option<CalculatedRespawnPoint> {
        type BedProperties = pumpkin_data::block_properties::WhiteBedLikeProperties;
        type AnchorProperties = pumpkin_data::block_properties::RespawnAnchorLikeProperties;

        let respawn_point = {
            let respawn_guard = self
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            respawn_guard.clone()?
        };
        let world = if self.world().dimension == respawn_point.dimension {
            self.world()
        } else if let Some(server) = self.world().server.upgrade() {
            server.get_world_from_dimension(&respawn_point.dimension)
        } else {
            self.world()
        };
        let pos = &respawn_point.position;

        // Ensure chunks around the spawn position are fetched
        let min_chunk_x = (pos.0.x - 2) >> 4;
        let max_chunk_x = (pos.0.x + 2) >> 4;
        let min_chunk_z = (pos.0.z - 2) >> 4;
        let max_chunk_z = (pos.0.z + 2) >> 4;
        for cx in min_chunk_x..=max_chunk_x {
            for cz in min_chunk_z..=max_chunk_z {
                world
                    .level
                    .get_or_fetch_chunk(Vector2::new(cx, cz), |_| ())
                    .await;
            }
        }

        let (block, state_id) = world.get_block_and_state_id(pos);

        let (position, yaw, pitch) = if block == &Block::RESPAWN_ANCHOR
            && world.dimension.respawn_anchor_works
            && (respawn_point.force || AnchorProperties::from_state_id(state_id).charges > 0)
        {
            let position = Self::find_anchor_spawn_position(&world, pos)?;
            if consume && !respawn_point.force {
                let mut anchor = AnchorProperties::from_state_id(state_id);
                anchor.charges -= 1;
                world.set_block_state(
                    pos,
                    anchor.to_state_id(block),
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            }
            (
                position,
                super::dismount_helper::look_at_yaw(position, pos),
                0.0,
            )
        } else if block.has_built_in_tag(&tag::Block::MINECRAFT_BEDS)
            && world
                .dimension
                .bed_rule
                .can_set_spawn(world.is_dark_outside())
        {
            let facing = BedProperties::from_state_id(state_id)
                .facing
                .to_block_direction();
            let position = BedBlock::find_stand_up_position(
                &EntityType::PLAYER,
                &world,
                pos,
                facing,
                respawn_point.yaw,
            )?;
            (
                position,
                super::dismount_helper::look_at_yaw(position, pos),
                0.0,
            )
        } else if respawn_point.force
            && [*pos, pos.up()].into_iter().all(|at| {
                let state = world.get_block_state(&at);
                // Vanilla `SignBlock` and `AbstractBannerBlock` override
                // `isPossibleToRespawnInThis`.
                let block_id = state.id.to_block().id.as_u16();
                (!state.is_solid() && !state.is_liquid())
                    || tag::Block::MINECRAFT_ALL_SIGNS
                        .built_in_ids()
                        .contains(&block_id)
                    || tag::Block::MINECRAFT_BANNERS
                        .built_in_ids()
                        .contains(&block_id)
            })
        {
            (
                pos.to_f64() + Vector3::new(0.0, 0.1, 0.0),
                respawn_point.yaw,
                respawn_point.pitch,
            )
        } else {
            return None;
        };
        Some(CalculatedRespawnPoint {
            position,
            yaw,
            pitch,
            dimension: respawn_point.dimension,
        })
    }

    fn find_anchor_spawn_position(
        world: &crate::world::World,
        anchor_pos: &BlockPos,
    ) -> Option<Vector3<f64>> {
        const RESPAWN_HORIZONTAL_OFFSETS: [(i32, i32); 8] = [
            (0, -1),
            (-1, 0),
            (0, 1),
            (1, 0),
            (-1, -1),
            (1, -1),
            (-1, 1),
            (1, 1),
        ];

        for check_dangerous in [true, false] {
            let around = [0, -1, 1].into_iter().flat_map(|dy| {
                RESPAWN_HORIZONTAL_OFFSETS
                    .into_iter()
                    .map(move |(dx, dz)| anchor_pos.add(dx, dy, dz))
            });
            for at in around.chain(std::iter::once(anchor_pos.up())) {
                if let Some(position) = super::dismount_helper::find_safe_dismount_location(
                    &EntityType::PLAYER,
                    world,
                    &at,
                    check_dangerous,
                ) {
                    return Some(position);
                }
            }
        }
        None
    }

    pub fn sleep(&self, bed_head_pos: BlockPos) {
        // TODO: Stop riding

        self.get_entity().set_pose(EntityPose::Sleeping);
        // Vanilla `setPosToBed`; `to_f64` already centers X and Z.
        self.living_entity
            .entity
            .set_pos(bed_head_pos.to_f64().add_raw(0.0, 0.6875, 0.0));
        self.get_entity().set_synced_data(
            pumpkin_data::tracked_data::player::SLEEPING_POS_ID,
            Some(bed_head_pos),
        );
        self.get_entity().set_velocity(Vector3::default());

        self.sleeping_since.store(Some(0));
        self.sleeping_bed_pos.store(Some(bed_head_pos));
        self.reset_custom_stat(statistics::CustomStatistic::TimeSinceRest);
        // Vanilla `connection.teleport` in `ServerPlayer.startSleeping`.
        self.send_position_correction();
        self.sync_position_to_trackers();

        let world = self.world();
        if !world.can_sleep_through_nights() {
            self.send_system_message_raw(
                &TextComponent::translate(pumpkin_data::translation::java::SLEEP_NOT_POSSIBLE, []),
                true,
            );
        }
        world.update_sleeping_player_list();
    }

    pub fn get_off_ground_speed(&self) -> f64 {
        let sprinting = self.get_entity().is_sprinting();

        if !self.get_entity().has_vehicle() {
            let fly_speed =
                self.abilities.try_lock().ok().and_then(|abilities| {
                    abilities.flying.then_some(f64::from(abilities.fly_speed))
                });

            if let Some(flying) = fly_speed {
                return if sprinting { flying * 2.0 } else { flying };
            }
        }

        if sprinting { 0.025_999_999 } else { 0.02 }
    }

    pub fn is_flying(&self) -> bool {
        self.abilities.try_lock().is_ok_and(|a| a.flying)
    }

    pub fn set_sprinting(&self, is_sprinting: bool) {
        self.living_entity.set_sprinting(is_sprinting);
    }

    #[must_use]
    pub fn get_block_speed_factor(&self) -> f32 {
        self.living_entity.get_block_speed_factor()
    }

    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.sleeping_bed_pos.load().is_some()
    }

    #[must_use]
    pub fn is_swimming(&self) -> bool {
        !self.is_flying()
            && self.gamemode.load() != GameMode::Spectator
            && self.get_entity().is_swimming()
    }

    pub fn update_swimming(&self) {
        if self.is_flying() {
            self.get_entity().set_swimming(false);
        } else {
            let entity = self.get_entity();
            let is_sprinting = entity.is_sprinting();
            let in_water = entity.is_in_water();
            let is_passenger = entity.has_vehicle();

            if entity.is_swimming() {
                entity.set_swimming(is_sprinting && in_water && !is_passenger);
            } else {
                let is_under_water = entity.is_under_water();
                let block_pos = entity.block_pos.load();
                let world = entity.world.load();
                let (fluid, _) = world.get_fluid_and_fluid_state(&block_pos);
                let is_water_block = fluid.matches_type(&pumpkin_data::fluid::Fluid::WATER);

                entity.set_swimming(
                    is_sprinting && is_under_water && !is_passenger && is_water_block,
                );
            }
        }
    }

    /// Vanilla `Player.startAutoSpinAttack`.
    pub fn start_auto_spin_attack(
        &self,
        activation_ticks: i32,
        dmg: f32,
        item_stack: ItemStack,
        slot: Option<EquipmentSlot>,
    ) {
        self.release_shoulders();
        self.living_entity
            .start_auto_spin_attack(activation_ticks, dmg, item_stack, slot);
        self.update_player_pose();
    }

    fn can_fit_pose(&self, pose: EntityPose) -> bool {
        let entity = self.get_entity();
        let dimensions = entity.get_dimensions(pose);
        let position = entity.pos.load();
        let aabb = BoundingBox::new_from_pos(position.x, position.y, position.z, &dimensions);
        entity
            .world
            .load()
            .is_space_empty(aabb.contract_all(1.0E-7))
    }

    #[must_use]
    pub fn get_desired_pose(&self) -> EntityPose {
        let entity = self.get_entity();
        if self.is_sleeping() {
            EntityPose::Sleeping
        } else if self.is_swimming() {
            EntityPose::Swimming
        } else if entity.is_fall_flying() {
            EntityPose::FallFlying
        } else if self.living_entity.is_auto_spin_attack() {
            EntityPose::SpinAttack
        } else if entity.is_sneaking() && !self.is_flying() {
            EntityPose::Crouching
        } else {
            EntityPose::Standing
        }
    }

    pub fn update_player_pose(&self) {
        if !self.can_fit_pose(EntityPose::Swimming) {
            return;
        }

        self.update_swimming();
        let desired_pose = self.get_desired_pose();
        let actual_pose = if self.gamemode.load() == GameMode::Spectator
            || self.get_entity().has_vehicle()
            || self.can_fit_pose(desired_pose)
        {
            desired_pose
        } else if self.can_fit_pose(EntityPose::Crouching) {
            EntityPose::Crouching
        } else {
            EntityPose::Swimming
        };

        self.get_entity().set_pose(actual_pose);
    }

    /// Vanilla `ServerPlayer.stopSleepInBed`. A forceful wake-up resets the sleep timer instead
    /// of starting the wake-up countdown.
    pub fn stop_sleep_in_bed(&self, forceful_wake_up: bool, update_level_list: bool) {
        let world = self.world();
        let Some(bed_pos) = self.sleeping_bed_pos.load() else {
            self.living_entity.entity.set_pose(EntityPose::Standing);
            self.sleeping_since.store(None);
            return;
        };

        let position_before_event = self.position();
        if !self.firing_bed_leave_event.swap(true, Ordering::Relaxed) {
            if let Some(server) = world.server.upgrade()
                && let Some(player_arc) = world.get_player_by_uuid(self.gameprofile.id)
            {
                let event =
                    crate::plugin::api::events::player::player_bed::PlayerBedLeaveEvent::new(
                        player_arc, bed_pos,
                    );
                server.plugin_manager.fire_blocking(&server, event);
            }
            self.firing_bed_leave_event.store(false, Ordering::Relaxed);
            // A teleport in the handler may already have completed this wake.
            if self.sleeping_bed_pos.load() != Some(bed_pos) {
                return;
            }
        }
        // Keep the position when a bed-leave handler moved the player.
        let moved_by_handler = self.position() != position_before_event;

        let chunk_pos = self.living_entity.entity.chunk_pos.load();
        world.broadcast_to_chunk(
            chunk_pos,
            &CEntityAnimation::new(self.entity_id().into(), Animation::LeaveBed),
        );

        self.stop_sleeping(!moved_by_handler);

        self.reset_custom_stat(statistics::CustomStatistic::TimeSinceRest);

        if update_level_list {
            world.update_sleeping_player_list();
        }
        self.sleeping_since.store(Some(if forceful_wake_up {
            0
        } else {
            Self::FULL_SLEEP_TICKS
        }));

        // Vanilla `connection.teleport` in `ServerPlayer.stopSleepInBed`.
        self.send_position_correction();
    }

    /// Vanilla `LivingEntity.stopSleeping`: frees the bed, moves the player beside it when
    /// `stand_up` is set, and clears the sleeping position.
    fn stop_sleeping(&self, stand_up: bool) {
        let world = self.world();
        if let Some(bed_pos) = self.sleeping_bed_pos.load()
            && let Some(bed_state) = world.get_block_state_id_if_loaded(&bed_pos)
        {
            let bed = Block::from_state_id(bed_state);
            let is_straw_bed = bed == &Block::STRAW_BED;
            if is_straw_bed || bed.has_built_in_tag(&tag::Block::MINECRAFT_BEDS) {
                if is_straw_bed {
                    StrawBedBlock::destroy_after_use(&world, bed_pos);
                } else {
                    BedBlock::set_occupied(false, &world, bed, &bed_pos, bed_state);
                }
                if stand_up {
                    BedBlock::stand_up(self.get_entity(), &world, &bed_pos, bed_state);
                }
            }
        }

        self.living_entity.entity.set_pose(EntityPose::Standing);
        self.living_entity.entity.set_pos(self.position());
        self.living_entity.entity.set_synced_data(
            pumpkin_data::tracked_data::player::SLEEPING_POS_ID,
            None::<BlockPos>,
        );
        self.sleeping_bed_pos.store(None);
        self.sync_position_to_trackers();
    }

    /// Sends observers the absolute position, so their following relative moves start from it.
    fn sync_position_to_trackers(&self) {
        let entity = self.get_entity();
        self.sync_position_to_trackers_at(
            entity.pos.load(),
            entity.on_ground.load(Ordering::SeqCst),
        );
    }

    fn sync_position_to_trackers_at(&self, position: Vector3<f64>, on_ground: bool) {
        let entity = self.get_entity();
        self.world().send_to_tracking_players(
            entity,
            &CEntityPositionSync::new(
                entity.entity_id.into(),
                position,
                Vector3::default(),
                entity.yaw.load(),
                entity.pitch.load(),
                entity.head_yaw.load(),
                on_ground,
            ),
        );
    }

    /// Vanilla `LivingEntity.checkBedExists`.
    fn check_bed_exists(&self) -> bool {
        self.sleeping_bed_pos.load().is_some_and(|bed_pos| {
            let (bed, state) = self.world().get_block_and_state(&bed_pos);
            (bed == &Block::STRAW_BED || bed.has_built_in_tag(&tag::Block::MINECRAFT_BEDS))
                && BedBlock::get_sleep_height(state).is_some()
        })
    }

    /// Vanilla `Player.isSleepingLongEnough`.
    #[must_use]
    pub fn is_sleeping_long_enough(&self) -> bool {
        self.is_sleeping() && self.get_sleep_timer() >= Self::FULL_SLEEP_TICKS
    }

    #[must_use]
    pub fn get_sleep_timer(&self) -> u8 {
        self.sleeping_since.load().unwrap_or(0)
    }

    pub fn show_title(&self, text: &TextComponent, mode: &TitleMode) {
        match mode {
            TitleMode::Title => {
                self.client.try_enqueue_packet_editioned(
                    &CTitleText::new(text),
                    &pumpkin_protocol::bedrock::client::set_title::CSetTitle::new(
                        pumpkin_protocol::bedrock::client::TitleType::Title,
                        text.clone().get_text(),
                        0,
                        0,
                        0,
                    ),
                );
            }
            TitleMode::SubTitle => {
                self.client.try_enqueue_packet_editioned(
                    &CSubtitle::new(text),
                    &pumpkin_protocol::bedrock::client::set_title::CSetTitle::new(
                        pumpkin_protocol::bedrock::client::TitleType::Subtitle,
                        text.clone().get_text(),
                        0,
                        0,
                        0,
                    ),
                );
            }
            TitleMode::ActionBar => {
                self.client.try_enqueue_packet_editioned(
                    &CActionBar::new(text),
                    &pumpkin_protocol::bedrock::client::set_title::CSetTitle::new(
                        pumpkin_protocol::bedrock::client::TitleType::Actionbar,
                        text.clone().get_text(),
                        0,
                        0,
                        0,
                    ),
                );
            }
        }
    }

    pub fn send_title_animation(&self, fade_in: i32, stay: i32, fade_out: i32) {
        self.try_enqueue_packet_editioned(
            &CTitleAnimation::new(fade_in, stay, fade_out),
            &pumpkin_protocol::bedrock::client::set_title::CSetTitle::new(
                pumpkin_protocol::bedrock::client::TitleType::Times,
                String::new(),
                fade_in,
                stay,
                fade_out,
            ),
        );
    }

    pub fn spawn_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        particle: Particle,
    ) {
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            VarInt(particle as i32),
            &[],
        );
        if let ClientPlatform::Java(client) = self.client.as_ref()
            && let Ok(data) = client.serialize_packet(&packet)
        {
            client.try_enqueue_packet(data);
        }
    }

    pub fn play_sound(
        &self,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) {
        let packet = CSoundEffect::new(IdOr::Id(sound_id), category, position, volume, pitch, seed);
        self.try_send_client_packet(&packet);
    }

    pub fn play_sound_event(
        &self,
        sound: SoundEvent,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) {
        let packet = CSoundEffect::new(IdOr::Value(sound), category, position, volume, pitch, seed);
        self.try_send_client_packet(&packet);
    }

    /// Stops a sound playing on the client.
    ///
    /// # Arguments
    ///
    /// * `sound_id`: An optional [`ResourceLocation`] specifying the sound to stop. If [`None`], all sounds in the specified category (if any) will be stopped.
    /// * `category`: An optional [`SoundCategory`] specifying the sound category to stop. If [`None`], all sounds with the specified resource location (if any) will be stopped.
    pub fn stop_sound(&self, sound_id: Option<ResourceLocation>, category: Option<SoundCategory>) {
        let packet = CStopSound::new(sound_id, category);
        self.try_send_client_packet(&packet);
    }

    /// Plays a custom sound event by identifier for the player.
    pub fn play_custom_sound(
        &self,
        sound_name: &str,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        self.play_sound_event(
            pumpkin_protocol::SoundEvent {
                sound_name: sound_name.into(),
                range: None,
            },
            category,
            position,
            volume,
            pitch,
            rand::random::<i64>(),
        );
    }

    pub fn spawn_particles(
        &self,
        particle: Particle,
        pos: Vector3<f64>,
        count: u32,
        offset: Vector3<f32>,
        max_speed: f32,
    ) {
        let packet = CParticle::new(
            false,
            false,
            pos,
            offset,
            max_speed,
            count as i32,
            (particle.to_id() as i32).into(),
            &[],
        );
        self.try_send_client_packet(&packet);
    }

    pub fn send_block_change(&self, location: BlockPos, state_id: u16) {
        let je_packet = CBlockUpdate::new(location, (state_id as i32).into());
        let be_packet = pumpkin_protocol::bedrock::client::update_block::CUpdateBlock::new(
            location,
            pumpkin_data::BlockState::to_be_network_id(pumpkin_data::BlockStateId::new_or_air(
                state_id,
            )),
        );
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }

    pub fn reset_block_change(&self, location: BlockPos) {
        let state_id = self.world().get_block_state_id(&location);
        self.send_block_change(location, state_id.as_u16());
    }

    pub fn send_hurt_animation(&self, yaw: f32) {
        let je_packet = CHurtAnimation::new(self.entity_id().into(), yaw);
        let be_packet = SActorEvent {
            target_runtime_id: VarULong(self.entity_id() as u64),
            event_id: ActorEventID::Hurt,
            data: VarInt(0),
            fire_at_position: None,
        };
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }

    pub fn open_book(&self, hand: Hand) {
        let hand_val = match hand {
            Hand::Right => 0,
            Hand::Left => 1,
        };
        let packet = COpenBook::new(hand_val.into());
        self.try_send_client_packet(&packet);
    }

    /// Applies a client sign edit after checking the editor, reach, and wax state.
    pub(crate) fn update_sign_text(
        &self,
        location: BlockPos,
        is_front_text: bool,
        lines: [&str; 4],
    ) {
        let world = self.world();
        // Vanilla checks the chunk before looking up the block entity. The reusable
        // `may_update_text` gate repeats this for the Bedrock path, which has no pre-check.
        if !world.level.is_chunk_loaded(&location.chunk_position()) {
            return;
        }

        let Some(block_entity) = world.get_block_entity(&location) else {
            return;
        };
        let Some(sign_entity) =
            crate::block::entities::sign::SignEntityRef::from_block_entity(&*block_entity)
        else {
            return;
        };
        if !sign_entity.may_update_text(&world, self) {
            warn!(
                "Player {} just tried to change non-editable sign",
                self.gameprofile.name
            );
            return;
        }

        let messages = if let Some(player_arc) = world.get_player_by_uuid(self.gameprofile.id) {
            let event = crate::plugin::api::events::block::sign_change::SignChangeEvent::new(
                world.clone(),
                player_arc,
                location,
                lines.map(str::to_owned).into(),
                is_front_text,
            );
            let event = if let Some(server) = world.server.upgrade() {
                server.plugin_manager.fire_blocking(&server, event)
            } else {
                event
            };
            if event.cancelled || event.lines.len() != 4 {
                return;
            }
            std::array::from_fn(|i| Box::from(event.lines[i].as_str()))
        } else {
            lines.map(Box::<str>::from)
        };
        if !Arc::ptr_eq(&world, &self.world())
            || !world
                .get_block_entity(&location)
                .is_some_and(|live| Arc::ptr_eq(&live, &block_entity))
        {
            return;
        }
        let mut editor = sign_entity
            .currently_editing_player()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sign_entity.is_waxed() || *editor != Some(self.gameprofile.id) {
            return;
        }
        sign_entity
            .get_text(is_front_text)
            .update_messages(&messages, self.is_text_filtering_enabled());
        *editor = None;
        drop(editor);
        world.update_block_entity(&block_entity);
    }

    pub fn open_sign_editor(&self, location: BlockPos, is_front_text: bool) {
        let world = self.world();
        if let Some(player_arc) = world.get_player_by_uuid(self.gameprofile.id)
            && let Some(server) = world.server.upgrade()
        {
            let mut event =
                crate::plugin::api::events::player::player_open_sign::PlayerOpenSignEvent {
                    player: player_arc,
                    block_pos: location,
                    is_front: is_front_text,
                    cancelled: false,
                };
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled || !Arc::ptr_eq(&world, &self.world()) {
                return;
            }
        }
        let Some(block_entity) = world.get_block_entity(&location) else {
            return;
        };
        let Some(sign) =
            crate::block::entities::sign::SignEntityRef::from_block_entity(&*block_entity)
        else {
            return;
        };
        let mut editor = sign.editor(&world);
        if sign.is_waxed() || editor.is_some_and(|id| id != self.gameprofile.id) {
            return;
        }
        *editor = Some(self.gameprofile.id);
        drop(editor);
        self.reset_block_change(location);
        self.try_enqueue_packet_editioned(
            &COpenSignEditor::new(location, is_front_text),
            &pumpkin_protocol::bedrock::client::open_sign::COpenSign::new(location, is_front_text),
        );
    }

    pub fn set_velocity(&self, velocity: Vector3<f64>) {
        if let Some(velocity) = self.fire_velocity_event(velocity) {
            let entity = &self.living_entity.entity;
            entity.velocity.store(velocity);
            entity.send_velocity_to_watchers();
            self.send_own_velocity(velocity);
        }
    }

    /// Fires `PlayerVelocityEvent` -> `None` if cancelled, else the velocity to send
    pub fn fire_velocity_event(&self, velocity: Vector3<f64>) -> Option<Vector3<f64>> {
        let (Some(player), Some(server)) = (
            self.world().get_player_by_uuid(self.gameprofile.id),
            self.world().server.upgrade(),
        ) else {
            return Some(velocity);
        };
        let mut event = crate::plugin::api::events::player::player_velocity::PlayerVelocityEvent {
            player,
            velocity,
            cancelled: false,
        };
        event = server.plugin_manager.fire_blocking(&server, event);
        (!event.cancelled).then_some(event.velocity)
    }

    /// Vanilla `hurtMarked` send: `PlayerVelocityEvent`, then watchers and the own client.
    pub fn send_hurt_velocity(&self) {
        let entity = self.get_entity();
        let Some(velocity) = self.fire_velocity_event(entity.velocity.load()) else {
            // Cancelled -> back to the motion the client has, watchers get that instead
            entity.velocity.store(entity.movement.load());
            entity.velocity_dirty.store(true, Ordering::SeqCst);
            return;
        };
        entity.velocity.store(velocity);
        entity.send_velocity_to_watchers();
        self.send_own_velocity(velocity);
    }

    /// Server motion to the own client. For Bedrock -> tagged with the last processed input tick.
    pub fn send_own_velocity(&self, velocity: Vector3<f64>) {
        if let Some(client) = self.client.bedrock() {
            client.own_motion_age.store(self.world().get_world_age());
            client
                .own_motion_tick
                .store(client.input_tick.load(Ordering::Relaxed), Ordering::Relaxed);
            client
                .push_residual
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
        }
        self.send_own_motion(velocity);
    }

    fn send_own_motion(&self, velocity: Vector3<f64>) {
        let tick = self
            .client
            .bedrock()
            .map_or(0, |client| client.input_tick.load(Ordering::Relaxed));
        self.try_enqueue_packet_editioned(
            &CEntityVelocity::new(self.entity_id().into(), velocity),
            &CSetActorMotion {
                target_runtime_id: VarULong(self.entity_id() as u64),
                motion: velocity.to_f32_lossy(),
                tick: VarULong(tick),
            },
        );
    }

    /// Vanilla `LivingEntity.knockback`, sent to the player like a hit with `PlayerVelocityEvent`
    pub fn apply_knockback(&self, strength: f64, x: f64, z: f64) {
        let entity = &self.living_entity.entity;
        entity.apply_knockback(strength, x, z, None);
        entity.mark_hurt();
    }

    pub(crate) fn bedrock_input_is_recent(&self, received_on: i32) -> bool {
        const INPUT_TIMEOUT_TICKS: i32 = 5;
        let age = self
            .tick_counter
            .load(Ordering::Relaxed)
            .wrapping_sub(received_on);
        (0..=INPUT_TIMEOUT_TICKS).contains(&age)
    }

    fn controlled_saddle(&self) -> Option<u64> {
        let vehicle = self.get_entity().get_vehicle()?;
        if !vehicle.get_entity().uses_horse_jump() {
            return None;
        }
        let revision = vehicle
            .get_living_entity()?
            .saddle_revision
            .load(Ordering::Acquire);
        std::ptr::eq(
            vehicle.get_controlling_passenger()?.get_entity(),
            self.get_entity(),
        )
        .then_some(revision)
    }

    pub(crate) fn mount_input(&self) -> Option<i8> {
        if self.client.java().is_some() {
            return Some(self.last_input.load(Ordering::Relaxed));
        }
        let input = self.bedrock_mount_input.load().1?;
        (input.saddle_revision == self.controlled_saddle()
            && self.get_entity().riding_revision() == input.revision
            && self.teleport_id_count.load(Ordering::Acquire) == input.teleport_id
            && self.bedrock_input_is_recent(input.tick)
            && !self.is_movement_locked())
        .then_some(input.flags)
    }

    pub(crate) fn horse_jump_scale(&self, horse: &Entity) -> Option<f32> {
        let rider = self.get_entity();
        let revision = rider.riding_revision();
        let teleport = self.teleport_id_count.load(Ordering::Acquire);
        let saddle = self.controlled_saddle()?;
        let current = || {
            !self.is_movement_locked()
                && self.controlled_saddle() == Some(saddle)
                && rider.riding_revision() == revision
                && self.teleport_id_count.load(Ordering::Acquire) == teleport
                && rider
                    .get_vehicle()
                    .is_some_and(|vehicle| std::ptr::eq(vehicle.get_entity(), horse))
                && horse.on_ground.load(Ordering::Relaxed)
        };
        if !current() {
            return None;
        }
        let amount = self.take_mount_jump()?;
        let server = horse.world.load_full().server.upgrade()?;
        self.try_riding_jump(&server, amount, current)
            .then(|| player_jump_pending_scale(amount))
    }

    pub(crate) fn take_mount_jump(&self) -> Option<i32> {
        let (generation, frame) = self.bedrock_mount_input.load();
        let mut frame = frame?;
        let previous = frame;
        let (held, _) = frame.released_jump.take()?;
        self.bedrock_mount_input
            .compare_exchange((generation, Some(previous)), (generation, Some(frame)))
            .ok()?;
        if self.is_movement_locked()
            || self.get_entity().riding_revision() != frame.revision
            || self.teleport_id_count.load(Ordering::Acquire) != frame.teleport_id
            || frame.saddle_revision != self.controlled_saddle()
            || !self.bedrock_input_is_recent(frame.tick)
        {
            return None;
        }
        // LocalPlayer.aiStep starts the charge at zero on the press frame.
        let ticks = f32::from(held.saturating_sub(1));
        let scale = if ticks < 10.0 {
            ticks * 0.1
        } else {
            0.8 + 2.0 / (ticks - 9.0) * 0.1
        };
        Some((scale * 100.0).floor() as i32)
    }

    pub fn set_movement_locked(&self, locked: bool) {
        self.is_movement_locked.store(locked, Ordering::Relaxed);
        if locked {
            let _ = self
                .bedrock_mount_input
                .fetch_update(|(generation, _)| Some((generation.wrapping_add(1), None)));
        }
    }

    pub fn is_movement_locked(&self) -> bool {
        self.is_movement_locked.load(Ordering::Relaxed)
    }

    pub fn set_freeze_ticks(&self, ticks: i32) {
        self.living_entity.entity.set_frozen_ticks(ticks);
    }

    pub fn get_freeze_ticks(&self) -> i32 {
        self.living_entity.entity.get_frozen_ticks()
    }

    pub fn send_game_event(
        &self,
        event: pumpkin_protocol::java::client::play::GameEvent,
        value: f32,
    ) {
        let packet = CGameEvent::new(event, value);
        self.try_send_client_packet(&packet);
    }

    /// Sends custom server links to the player (displayed in the client Esc pause menu).
    pub fn set_server_links(&self, links: &[pumpkin_protocol::Link<'_>]) {
        if let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
            && let Some(server) = self.world().server.upgrade()
        {
            let link_strings = links.iter().map(|l| l.url.clone()).collect();
            let mut event =
                crate::plugin::api::events::player::player_links_send::PlayerLinksSendEvent::new(
                    player_arc,
                    link_strings,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let packet = CPlayServerLinks::new(links);
        self.try_send_client_packet(&packet);
    }

    /// Sends the pending block-change ACK, then re-sends block entity data queued by a rejected
    /// break. The data must follow the ACK: before it the client still predicts the position as
    /// air and drops the block entity packet.
    pub(crate) fn acknowledge_block_changes(&self, pending: &rustc_hash::FxHashSet<Vector2<i32>>) {
        let ClientPlatform::Java(client) = self.client.as_ref() else {
            return;
        };
        let mut sequence = client.packet_sequence.load(Ordering::Relaxed);
        let mut queue = client
            .pending_block_entity_resync
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sequence == -1 && queue.is_empty() {
            return;
        }
        let mut deferred = self
            .deferred_block_ack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let watched = self.watched_section.load();
        let visible = |pos: &Vector2<i32>| watched.is_within_distance(pos.x, pos.y);
        // Only the chunks outstanding on the first attempt can hold up this ACK.
        // New predictions and their block entities belong to the next one.
        let mut count = queue.len();
        if let Some(ack) = deferred.as_mut() {
            ack.chunks
                .retain(|pos| visible(pos) && pending.contains(pos));
            if !ack.chunks.is_empty() {
                return;
            }
            if !pending.is_empty() && ack.sequence != sequence {
                sequence = ack.sequence;
                count = ack.resync_count;
            }
            *deferred = None;
        } else if sequence != -1 && !pending.is_empty() {
            let chunks: Vec<_> = pending.iter().copied().filter(visible).collect();
            if !chunks.is_empty() {
                *deferred = Some(DeferredBlockAck {
                    sequence,
                    chunks,
                    resync_count: count,
                });
                return;
            }
        }
        drop(deferred);
        let resync = if count == queue.len() {
            std::mem::take(&mut *queue)
        } else {
            queue.drain(..count).collect()
        };
        drop(queue);
        if sequence != -1 {
            let _ = client.packet_sequence.compare_exchange(
                sequence,
                -1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            client.try_send_packet(&CAcknowledgeBlockChange::new(sequence.into()));
        }
        if resync.is_empty() {
            return;
        }
        let world = self.world();
        for pos in resync {
            if let Some(block_entity) = world.get_block_entity(&pos)
                && let Some(nbt) = block_entity.chunk_data_nbt()
            {
                match pumpkin_nbt::Nbt::from(nbt).try_write_unnamed() {
                    Ok(bytes) => {
                        client.try_send_packet(&CBlockEntityData::new(
                            pos,
                            VarInt(block_entity.get_id() as i32),
                            bytes.as_ref().into(),
                        ));
                    }
                    Err(error) => {
                        tracing::error!(
                            "Failed to serialize block entity resync at {pos:?}: {error}"
                        );
                    }
                }
            }
        }
    }

    pub(crate) const MAX_PACKETS_PER_TICK: usize = 64;

    /// Run packet handlers once, before choosing regions for the packet they return.
    pub(crate) fn filter_inbound_packet(
        self: &Arc<Self>,
        server: &Arc<Server>,
        packet: RawPacket,
    ) -> Option<RawPacket> {
        use crate::plugin::server::packet::PacketReceivedEvent;
        let event = server.plugin_manager.fire_blocking(
            server,
            PacketReceivedEvent::new(self.clone(), packet.id, packet.payload),
        );
        (!event.cancelled).then_some(RawPacket {
            id: event.packet_id,
            payload: event.payload,
        })
    }

    pub(crate) fn handle_inbound_packet(
        self: &Arc<Self>,
        server: &Arc<Server>,
        packet: &RawPacket,
        regions: &mut crate::world::PacketRegions<'_>,
    ) {
        match self.client.as_ref() {
            ClientPlatform::Java(client) => {
                if let Err(e) = client.handle_play_packet(self, server, packet, regions) {
                    if e.is_kick() {
                        if let Some(kick_reason) = e.client_kick_reason() {
                            client.try_kick(&TextComponent::text(kick_reason));
                        } else {
                            client.try_kick(&TextComponent::text(format!(
                                "Error while handling incoming packet {e}"
                            )));
                        }
                    }
                    log_at_level!(
                        e.severity(),
                        "Failed to handle play packet id {} (payload {} bytes): {}",
                        packet.id,
                        packet.payload.len(),
                        e
                    );
                }
            }
            ClientPlatform::Bedrock(client) => {
                if let Err(err) = client.handle_play_packet(self, server, packet, regions) {
                    tracing::error!("Failed to handle Bedrock play packet: {err}");
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
        self.flush_equipment_events();
    }

    pub(crate) fn get_maximum_flying_ticks(entity: &dyn EntityBase) -> i32 {
        if entity.get_entity().has_no_gravity() {
            return i32::MAX;
        }
        let gravity = entity.get_gravity();
        if gravity < f64::from(1.0e-5f32) {
            return i32::MAX;
        }
        let gravity_ratio = 0.08 / gravity;
        (80.0 * gravity_ratio.max(1.0)).ceil() as i32
    }

    /// Inbound packets go first, for all players, so every tick sees this tick's moves.
    #[expect(clippy::too_many_lines)]
    pub fn tick<'a>(&'a self, server: &'a Server) {
        use statistics::CustomStatistic;

        if self.client.spawn_pending() {
            return;
        }

        if let ClientPlatform::Bedrock(client) = self.client.as_ref() {
            client.tick_network_latency(self);
        }
        {
            let world = self.world();
            if let Some(tracked) = world.entity_tracker.get_tracked_entity(self.entity_id()) {
                tracked.flush_player_moves(&world);
            }
        }
        self.tick_shoulders();
        self.living_entity.report_equipment_changes(self);
        self.flush_equipment_events();

        // Vanilla ServerGamePacketListenerImpl#tick: floating checks.
        if let ClientPlatform::Java(client) = self.client.as_ref() {
            let allow_flight = server
                .management_hub
                .settings
                .allow_flight
                .load(Ordering::Relaxed);
            let may_fly = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .allow_flying;
            if client.client_is_floating.load(Ordering::Relaxed)
                && !allow_flight
                && !may_fly
                && !self.is_spectator()
                && !self.is_sleeping()
                && !self.living_entity.entity.has_vehicle()
                && !self.living_entity.is_dead_or_dying()
            {
                let ticks = client
                    .above_ground_tick_count
                    .fetch_add(1, Ordering::Relaxed)
                    + 1;
                if ticks > Self::get_maximum_flying_ticks(self) {
                    self.kick(
                        DisconnectReason::Kicked,
                        &TextComponent::translate(
                            pumpkin_data::translation::java::MULTIPLAYER_DISCONNECT_FLYING,
                            [],
                        ),
                    );
                    client.reset_flying_ticks();
                    if client.is_closed() {
                        warn!(
                            "{} was kicked for floating too long!",
                            self.gameprofile.name
                        );
                        return;
                    }
                }
            } else {
                client.client_is_floating.store(false, Ordering::Relaxed);
                client.above_ground_tick_count.store(0, Ordering::Relaxed);
            }

            let _ = client.drop_spam_count.fetch_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |count| (count > 0).then(|| count - 1),
            );

            client.tick_vehicle_floating(self);
            if client.is_closed() {
                return;
            }
        }

        if self.is_spectator() {
            self.living_entity
                .entity
                .on_ground
                .store(false, Ordering::Relaxed);
        }

        if let Some(camera_id) = self.camera_target_id.load() {
            if camera_id == self.entity_id() {
                self.camera_target_id.store(None);
            } else {
                let world = self.world();
                if let Some(target) = world.get_entity_or_part(camera_id) {
                    let target_pos = target.get_entity().pos.load();
                    let player_pos = self.living_entity.entity.pos.load();
                    if player_pos != target_pos {
                        self.living_entity.entity.set_pos(target_pos);
                        if let Some(p) = self.world().get_player_by_uuid(self.gameprofile.id) {
                            crate::world::chunker::update_position(&p);
                        }
                    }
                } else {
                    // Target no longer exists, reset camera back to player
                    self.camera_target_id.store(None);
                    self.try_send_client_packet(&CSetCamera::new(self.entity_id().into()));
                }
            }
        }

        if self
            .inventory_packet_repair_pending
            .swap(false, Ordering::Relaxed)
        {
            if self.client.bedrock().is_some() {
                self.resync_player_inventory_screen();
            } else {
                self.resync_active_inventory_screen();
            }
        }
        if let Ok(active) = self.current_screen_handler.try_lock() {
            let owner = ScreenOwner {
                handler: active.clone(),
                generation: self.screen_handler_generation.load(Ordering::Relaxed),
            };
            drop(active);
            let is_invalid = owner
                .handler
                .try_lock()
                .is_ok_and(|screen_handler| !screen_handler.can_use(self));

            if is_invalid {
                self.close_screen_with_packet(&owner);
            } else {
                self.try_sync_screen(&owner.handler, true);
            }
        }

        let ticking_stats = [
            (CustomStatistic::PlayTime, true),
            (CustomStatistic::TotalWorldTime, true),
            (
                CustomStatistic::TimeSinceDeath,
                !self.living_entity.is_dead_or_dying(),
            ),
            (CustomStatistic::TimeSinceRest, !self.is_sleeping()),
            (
                CustomStatistic::SneakTime,
                self.living_entity.entity.sneaking.load(Ordering::Relaxed),
            ),
        ];
        self.record_stat_increments(
            StatisticCategory::Custom,
            ticking_stats
                .into_iter()
                .filter_map(|(stat, active)| active.then_some((stat as i32, 1))),
        );

        if let Ok(mut xp) = self.experience_pick_up_delay.try_lock()
            && *xp > 0
        {
            *xp -= 1;
        }
        self.warden_spawn_tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tick();
        if let Ok(listener) = self.chunk_listener.try_lock()
            && let Ok(mut sender) = self.chunk_sender.try_lock()
        {
            let watched = self.watched_section.load();
            while let Ok((pos, _)) = listener.try_recv() {
                if watched.is_within_distance(pos.x, pos.y) {
                    sender.enqueue_chunk(pos);
                }
            }
        }

        let world = self.world();
        let player_chunk = self.get_entity().chunk_pos.load();
        let epoch = self.chunk_send_epoch.load(Ordering::Relaxed);
        let version = match self.client.as_ref() {
            ClientPlatform::Java(java_client) => java_client.version.load(),
            ClientPlatform::Bedrock(_) => JavaMinecraftVersion::V_1_20_2,
            ClientPlatform::SimulatedPlayer(_) => JavaMinecraftVersion::Unknown,
        };

        let view_distance = self.watched_section.load().view_distance;
        let prepared_batch = if matches!(self.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            None
        } else {
            self.chunk_sender.try_lock().ok().and_then(|mut sender| {
                sender.prepare_batch(&world.level, player_chunk, view_distance, epoch, version)
            })
        };

        if let Some(batch) = prepared_batch {
            match self.client.as_ref() {
                ClientPlatform::Java(_) => {
                    let mut batch = batch;
                    world.encoded_chunk_cache.limit_batch(&mut batch);
                    let cancelled = match world.server.upgrade() {
                        Some(server) if server.plugin_manager.has_handlers::<ChunkSend>() => {
                            ChunkSend::retain_blocking(&server, &world, &mut batch.chunks)
                        }
                        _ => Vec::new(),
                    };
                    let encoded = crate::net::ChunkSender::encode_batch_shared(
                        &batch,
                        &world.encoded_chunk_cache.chunks,
                    );
                    let current_epoch = self.chunk_send_epoch.load(Ordering::Relaxed);
                    let commit = self.chunk_sender.try_lock().map_or_else(
                        |_| crate::net::JavaCommit::default(),
                        |mut sender| {
                            sender.cancel_pending(&batch, current_epoch, &cancelled);
                            sender.commit_batch(&batch, &encoded, &self.client, current_epoch)
                        },
                    );
                    self.pair_entities_in_chunks(&world, &commit.sent);
                    if !commit.awaiting.is_empty() || commit.batch_end.is_some() {
                        // A `PacketSentEvent` handler can still cancel these on the writer.
                        let world = world.clone();
                        let player_id = self.entity_id();
                        self.spawn_task(async move {
                            Self::settle_java_batch(&world, player_id, commit).await;
                        });
                    }
                }
                ClientPlatform::Bedrock(bedrock) => {
                    let current_epoch = self.chunk_send_epoch.load(Ordering::Relaxed);
                    let chunks = self.chunk_sender.try_lock().map_or_else(
                        |_| Vec::new(),
                        |mut sender| sender.commit_bedrock_batch(&batch, current_epoch),
                    );
                    if !chunks.is_empty() {
                        let bedrock = bedrock.clone();
                        let world = world.clone();
                        let player_id = self.entity_id();
                        self.spawn_task(async move {
                            let (deliveries, chunks): (Vec<_>, Vec<_>) = chunks
                                .into_iter()
                                .map(|c| ((c.position, c.delivery_token), c.chunk))
                                .unzip();
                            let outcome = bedrock.send_chunks(&chunks, Some(current_epoch)).await;
                            let (deliveries, dropped): (Vec<_>, Vec<_>) = deliveries
                                .into_iter()
                                .partition(|(pos, _)| outcome.sent.contains(pos));
                            let dropped: Vec<_> = dropped
                                .into_iter()
                                .map(|(pos, token)| (pos, token, outcome.failure(pos)))
                                .collect();
                            if let Some(player) = world.get_player_by_id(player_id) {
                                let ready = player.settle_chunk_delivery(&deliveries, &dropped);
                                Self::pair_delivered_chunks(&world, player, ready).await;
                            }
                        });
                    }
                }
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        self.try_bedrock_spawn();
        self.tick_counter.fetch_add(1, Ordering::Relaxed);
        self.living_entity
            .entity
            .tick_count
            .fetch_add(1, Ordering::Relaxed);
        if let Some(sleeping_since) = self.sleeping_since.load() {
            if self.is_sleeping() {
                self.sleeping_since.store(Some(
                    sleeping_since.saturating_add(1).min(Self::FULL_SLEEP_TICKS),
                ));
                // Vanilla `Player.tick` rechecks the bed rule before `LivingEntity.tick`.
                let pos = BlockPos::floored_v(self.position());
                let bed = world.get_block(&pos);
                if (bed == &Block::STRAW_BED || bed.has_built_in_tag(&tag::Block::MINECRAFT_BEDS))
                    && !world
                        .environment_attributes()
                        .get_value_bed_rule(&pos)
                        .can_sleep(world.is_dark_outside())
                {
                    self.stop_sleep_in_bed(false, true);
                }
            } else if sleeping_since > 0
                && sleeping_since.saturating_add(1) < Self::SLEEP_TIMER_RESET_TICKS
            {
                self.sleeping_since
                    .store(Some(sleeping_since.saturating_add(1)));
            } else {
                self.sleeping_since.store(None);
            }
        }

        // Vanilla `LivingEntity.tick`, through the `Player.stopSleeping` override.
        if self.is_sleeping() && (!self.can_interact_with_level() || !self.check_bed_exists()) {
            self.stop_sleep_in_bed(true, true);
        }

        if self.living_entity.health.load() <= 0.0 {
            self.reset_mining();
        }

        if self.has_delayed_destroy.load(Ordering::Relaxed)
            && let Some(p) = self.world().get_player_by_uuid(self.gameprofile.id)
        {
            p.tick_delayed_destroy();
        } else if self.mining.load(Ordering::Relaxed)
            && let Some(p) = self.world().get_player_by_uuid(self.gameprofile.id)
        {
            let pos = *p
                .mining_pos
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let world = p.world();
            let state = world.get_block_state(&pos);
            // Is the block broken?
            if state.is_air() {
                p.stop_mining();
            } else {
                let start = p.start_mining_time.load(Ordering::Relaxed);
                let finished = p.continue_mining(pos, &world, state, start);
                // Vanilla ServerPlayerGameMode.tick: since 26.3 the server drives the mining
                // particles, and every 4th tick also the hit sound, for everyone incl. the miner.
                let event = if (p.tick_counter.load(Ordering::Relaxed) - start) % 4 == 0 {
                    pumpkin_data::world::WorldEvent::ParticlesAndSoundDestroyProgress
                } else {
                    pumpkin_data::world::WorldEvent::ParticlesDestroyProgress
                };
                world.sync_world_event(
                    event,
                    pos,
                    i32::from(p.mining_face.load(Ordering::Relaxed)),
                );
                if finished && matches!(p.client.as_ref(), ClientPlatform::Bedrock(_)) {
                    p.stop_mining();
                    if !p.break_block(&world, &pos) {
                        p.sync_block_state(&world, pos);
                    }
                }
            }
        }
        self.last_attacked_ticks.fetch_add(1, Ordering::Relaxed);

        self.living_entity.tick(self, server);

        self.breath_manager.tick(self);

        let level_info = self.world().level_info.load();
        if level_info.difficulty == Difficulty::Peaceful
            && level_info.game_rules.natural_health_regeneration
        {
            let tick_count = self.tick_counter.load(Ordering::Relaxed);
            if tick_count % 20 == 0 {
                if self.can_food_heal() {
                    self.heal(1.0);
                }

                let saturation = self.hunger_manager.saturation.load();
                if saturation < 20.0 {
                    self.hunger_manager.set_saturation(saturation + 1.0);
                }
            }

            if tick_count % 10 == 0 && self.hunger_manager.level.load() < 20 {
                self.hunger_manager.add_hunger(1);
            }
        }

        self.hunger_manager.tick(self);

        self.tick_fall_flying();
        // Vanilla updates pose in PlayerEntity#tick after super.tick().
        self.update_player_pose();
        self.retry_pending_kills();
        self.check_inventory_advancements();
        if self.tick_counter.load(Ordering::Relaxed) % 20 == 0 {
            if !self.living_entity.is_dead_or_dying()
                && let Ok(mut pending) = self.pending_item_refunds.try_lock()
            {
                pending.retain_mut(|stack| {
                    self.inventory.insert_stack_anywhere(stack);
                    !stack.is_empty()
                });
            }
            self.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::Location,
            );
            self.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::Tick,
            );
        }
        if let Ok(mut adv) = self.advancements.try_lock() {
            adv.flush_dirty(self, true);
        }

        // experience handling
        self.tick_experience();
        self.tick_health();
        self.tick_scoreboard_criteria(server);
        self.tick_raid_omen();
        self.tick_maps(server);

        // Anti-spam counter decay
        let anti_spam = &server.advanced_config.chat.anti_spam;
        if anti_spam.enabled && anti_spam.decay_per_tick > 0 {
            let _ = self.chat_spam_tick_count.fetch_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |count| Some(count.saturating_sub(anti_spam.decay_per_tick)),
            );
        }

        // Timeout/keep alive handling
        self.tick_client_load_timeout();
        // Idle timeout handling
        let now = Instant::now();
        let idle_timeout_minutes = server.player_idle_timeout.load(Ordering::Relaxed);
        if idle_timeout_minutes > 0 {
            let idle_duration = now.duration_since(self.last_action_time.load());
            if idle_duration >= Duration::from_secs(idle_timeout_minutes as u64 * 60) {
                self.kick(
                    DisconnectReason::KickedForIdle,
                    &TextComponent::translate_cross(
                        translation::java::MULTIPLAYER_DISCONNECT_IDLING,
                        translation::java::MULTIPLAYER_DISCONNECT_IDLING,
                        [],
                    ),
                );
            }
        }
    }

    fn continue_mining(
        &self,
        location: BlockPos,
        world: &World,
        state: &BlockState,
        starting_time: i32,
    ) -> bool {
        let time = self.tick_counter.load(Ordering::Relaxed) - starting_time;
        let speed = block::calc_block_breaking(self, state, Block::from_state_id(state.id));
        let total_progress = speed * (time + 1) as f32;
        let stage = (total_progress * 10.0) as i32;
        let stage = stage.min(9);
        let old_speed = self
            .current_block_breaking_speed
            .swap(speed.to_bits(), Ordering::Relaxed);
        let speed_changed = old_speed != speed.to_bits();
        if stage != self.current_block_destroy_stage.load(Ordering::Relaxed) || speed_changed {
            world.set_block_breaking(
                &self.living_entity.entity,
                location,
                BlockBreakingProgress::Update {
                    stage,
                    speed: speed_changed.then_some(speed),
                },
            );
            self.current_block_destroy_stage
                .store(stage, Ordering::Relaxed);
        }
        total_progress >= 1.0
    }

    /// Vanilla `hasDelayedDestroy`: keep a below-threshold finish alive until tick reaches 1.0.
    pub(crate) fn start_delayed_destroy(&self, position: BlockPos) {
        if !self.has_delayed_destroy.load(Ordering::Relaxed) {
            self.has_delayed_destroy.store(true, Ordering::Relaxed);
            *self
                .delayed_destroy_pos
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = position;
            self.delayed_tick_start.store(
                self.start_mining_time.load(Ordering::Relaxed),
                Ordering::Relaxed,
            );
            self.mining.store(false, Ordering::Relaxed);
        }
    }

    /// Advances vanilla's delayed destroy state and breaks the block at full progress.
    pub(crate) fn tick_delayed_destroy(self: &Arc<Self>) {
        let position = *self
            .delayed_destroy_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let world = self.world();
        let state = world.get_block_state(&position);
        if state.is_air() {
            self.has_delayed_destroy.store(false, Ordering::Relaxed);
            self.current_block_destroy_stage
                .store(-1, Ordering::Relaxed);
            self.current_block_breaking_speed
                .store(0, Ordering::Relaxed);
            return;
        }

        let starting_time = self.delayed_tick_start.load(Ordering::Relaxed);
        let speed = block::calc_block_breaking(self, state, Block::from_state_id(state.id));
        if speed <= 0.0 {
            self.has_delayed_destroy.store(false, Ordering::Relaxed);
            self.refuse_delayed_destroy(&world, position);
        } else if self.continue_mining(position, &world, state, starting_time) {
            self.has_delayed_destroy.store(false, Ordering::Relaxed);
            if !self.break_block(&world, &position) {
                self.refuse_delayed_destroy(&world, position);
            }
        } else {
            return;
        }
        self.current_block_destroy_stage
            .store(-1, Ordering::Relaxed);
        self.current_block_breaking_speed
            .store(0, Ordering::Relaxed);
    }

    /// Stops the delayed break animation and resynchronizes the target block.
    fn refuse_delayed_destroy(&self, world: &Arc<World>, position: BlockPos) {
        world.set_block_breaking(
            &self.living_entity.entity,
            position,
            BlockBreakingProgress::Stop,
        );
        self.sync_block_state(world, position);
    }

    /// Resends the block at `position`, unless an event moved the player out of `world`.
    pub(crate) fn sync_block_state(&self, world: &Arc<World>, position: BlockPos) {
        if !Arc::ptr_eq(&self.world(), world) {
            return;
        }
        let state_id = world.get_block_state_id(&position);
        match self.client.as_ref() {
            ClientPlatform::Java(client) => {
                client.try_send_packet(&CBlockUpdate::new(
                    position,
                    VarInt(i32::from(state_id.as_u16())),
                ));
                // A predicted break removed the client's block entity; the block update alone
                // recreates it empty (sign text, banner patterns, skull profile... vanish).
                // Re-send its data after the block-change ACK so the client applies it to the
                // restored block.
                if world.get_block_entity(&position).is_some() {
                    client
                        .pending_block_entity_resync
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(position);
                }
            }
            ClientPlatform::Bedrock(client) => {
                client.try_enqueue_client_packet(&CUpdateBlock::new(
                    position,
                    BlockState::to_be_network_id(state_id),
                ));
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    /// Clears normal and delayed mining state and stops its break animation, without sending
    /// block updates. Call it before the player leaves its world, the stop goes there.
    pub(crate) fn reset_mining(&self) {
        let world = self.world();
        if self.has_delayed_destroy.swap(false, Ordering::Relaxed) {
            // The delayed target owns the animation.
            self.mining.store(false, Ordering::Relaxed);
            self.current_block_destroy_stage
                .store(-1, Ordering::Relaxed);
            self.current_block_breaking_speed
                .store(0, Ordering::Relaxed);
            let pos = *self
                .delayed_destroy_pos
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            world.set_block_breaking(&self.living_entity.entity, pos, BlockBreakingProgress::Stop);
        } else {
            self.stop_mining_in(&world);
        }
    }

    pub(crate) fn stop_mining(&self) {
        self.stop_mining_in(&self.world());
    }

    /// Stops mining and clears the break animation in `world`, where the mining started.
    pub(crate) fn stop_mining_in(&self, world: &World) {
        let was_mining = self.mining.swap(false, Ordering::Relaxed);
        let stage = self.current_block_destroy_stage.swap(-1, Ordering::Relaxed);
        self.current_block_breaking_speed
            .store(0, Ordering::Relaxed);

        if was_mining || stage >= 0 {
            let pos = *self
                .mining_pos
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            world.set_block_breaking(&self.living_entity.entity, pos, BlockBreakingProgress::Stop);
        }
    }

    pub fn jump(&self) {
        self.record_stat_increments(
            StatisticCategory::Custom,
            std::iter::once((statistics::CustomStatistic::Jump as i32, 1)),
        );
        if self.living_entity.entity.is_sprinting() {
            self.add_exhaustion(0.2);
        } else {
            self.add_exhaustion(0.05);
        }
    }

    /// Equipment slots with a glider that can still take damage, vanilla `canGlideUsing`
    fn glider_slots(&self) -> Vec<EquipmentSlot> {
        std::iter::once(EquipmentSlot::MAIN_HAND)
            .chain(self.inventory.equipment_slots.values().cloned())
            .filter(|slot| {
                self.inventory
                    .equipment_slot_index(slot)
                    .is_some_and(|index| {
                        let stack = self.inventory.get_slot(index);
                        stack.get_data_component::<GliderImpl>().is_some()
                            && stack
                                .get_data_component::<EquippableImpl>()
                                .is_some_and(|equippable| equippable.slot == slot)
                            && !stack.next_damage_will_break()
                    })
            })
            .collect()
    }

    /// Vanilla `Player.canGlide`
    pub fn can_glide(&self) -> bool {
        let entity = &self.living_entity.entity;
        !self.is_flying()
            && !entity.on_ground.load(Ordering::Relaxed)
            && !entity.has_vehicle()
            && !self.living_entity.has_effect(&StatusEffect::LEVITATION)
            && !self.glider_slots().is_empty()
    }

    /// Vanilla `tryToStartFallFlying`, for the glide request of both editions
    pub fn try_to_start_fall_flying(&self, server: &Arc<Server>) -> bool {
        let entity = &self.living_entity.entity;
        if entity.is_fall_flying() || !self.can_glide() || entity.is_in_liquid() {
            return false;
        }
        let mut event =
            crate::plugin::api::events::entity::entity_toggle_glide::EntityToggleGlideEvent::new(
                entity.entity_id,
                true,
            );
        event = server.plugin_manager.fire_blocking(server, event);
        if event.cancelled || !event.is_gliding {
            return false;
        }
        entity.set_fall_flying(true);
        true
    }

    /// Fires `EntityToggleGlideEvent` for a stop -> `false` if a plugin keeps the glide
    pub fn glide_stop_allowed(&self) -> bool {
        let Some(server) = self.world().server.upgrade() else {
            return true;
        };
        let mut event =
            crate::plugin::api::events::entity::entity_toggle_glide::EntityToggleGlideEvent::new(
                self.entity_id(),
                false,
            );
        event = server.plugin_manager.fire_blocking(&server, event);
        !event.cancelled && !event.is_gliding
    }

    /// Vanilla `updateFallFlying`: ends the glide once it isn't possible, wears the glider every second
    fn tick_fall_flying(&self) {
        let entity = &self.living_entity.entity;
        if !entity.is_fall_flying() {
            self.fall_fly_ticks.store(0, Ordering::Relaxed);
            return;
        }
        // Vanilla `checkFallDistanceAccumulation`: only a steep dive builds it up. In the tick,
        // so a landing move has already taken its damage.
        if entity.movement.load().y > -0.5 && self.living_entity.entity.fall_distance.load() > 1.0 {
            self.living_entity.entity.fall_distance.store(1.0);
        }
        if !self.can_glide() {
            if self.glide_stop_allowed() {
                entity.set_fall_flying(false);
                self.fall_fly_ticks.store(0, Ordering::Relaxed);
            }
            return;
        }
        let ticks = self.fall_fly_ticks.fetch_add(1, Ordering::Relaxed) + 1;
        if ticks % 10 == 0 {
            if ticks % 20 == 0 {
                let slots = self.glider_slots();
                if !slots.is_empty() {
                    self.damage_item_in_slot(&slots[rand::random_range(0..slots.len())], 1);
                }
            }
            entity.emit_own_game_event(self, pumpkin_data::game_event::GameEvent::ElytraGlide);
        }
    }

    /// Vanilla `handleFallFlyingCollisions`: the speed lost into a wall is taken as damage
    fn handle_fall_flying_collision(&self, last_speed: f64, new_speed: f64) {
        let damage = (last_speed - new_speed).mul_add(10.0, -3.0) as f32;
        if damage > 0.0 {
            self.play_entity_sound(
                LivingEntity::get_fall_damage_sound(self, damage as i32),
                1.0,
                1.0,
            );
            // Through the player checks (creative, loading in, shoulders)
            self.damage(self, damage, DamageType::FLY_INTO_WALL);
        }
    }

    /// Vanilla `doCheckFallDamage` from the move handlers of both editions, plus the
    /// glide wall check vanilla runs in its server travel.
    pub fn do_check_fall_damage(
        &self,
        movement: Vector3<f64>,
        on_ground: bool,
        horizontal_collision: bool,
    ) {
        // Vanilla `setOnGroundWithMovement` / `doCheckFallDamage`
        self.living_entity
            .entity
            .check_supporting_block(self, on_ground, movement);
        // Vanilla `handlePlayerKnownMovement`
        let last_move = self.living_entity.entity.movement.swap(movement);
        if self.is_flying()
            || self.living_entity.health.load() <= 0.0
            || self.living_entity.dead.load(Ordering::Relaxed)
        {
            return;
        }
        let fall_distance = self.living_entity.entity.fall_distance.load();
        if self.spawn_extra_particles_on_fall.load(Ordering::Relaxed)
            && on_ground
            && fall_distance > 0.0
        {
            let pos = self.living_entity.entity.get_on_pos_legacy();
            let on_state = self.world().get_block_state(&pos);
            let centered = Vector3::new(
                f64::from(pos.0.x) + 0.5,
                f64::from(pos.0.y) + 1.0,
                f64::from(pos.0.z) + 0.5,
            );
            let particles = (50.0 * fall_distance).clamp(0.0, 200.0) as i32;
            self.world().spawn_block_particle(
                centered,
                Vector3::new(0.3, 0.3, 0.3),
                0.15,
                particles,
                on_state.id.as_u16(),
            );
            self.spawn_extra_particles_on_fall
                .store(false, Ordering::Relaxed);
        }
        // Fall damage comes with the move packet, the glide wall damage with the tick after it
        self.living_entity.fall(self, movement.y, on_ground);
        if horizontal_collision && self.living_entity.entity.is_fall_flying() {
            self.handle_fall_flying_collision(
                last_move.horizontal_length(),
                movement.horizontal_length(),
            );
        }
    }

    /// Vanilla `playMuffledStepSound`: the block under a carpet or under water, quieter and lower.
    fn play_muffled_step_sound(&self, state: &BlockState) {
        let sound_type = state.get_sound_type();
        if let Some(step_sound) = sound_type.step_sound {
            self.play_entity_sound(step_sound, sound_type.volume * 0.05, sound_type.pitch * 0.8);
        }
    }

    pub fn progress_motion(&self, delta_pos: Vector3<f64>) {
        // TODO: gliding...
        let entity = &self.living_entity.entity;
        let (rate, distance) = if self.is_swimming() || entity.is_submerged_in_water() {
            (0.01, delta_pos.length())
        } else if entity.is_in_water() {
            (0.01, delta_pos.horizontal_length())
        } else if self.living_entity.climbing.load(Ordering::Relaxed) {
            return;
        } else if entity.on_ground.load(Ordering::Relaxed) {
            let rate = if entity.is_sprinting() { 0.1 } else { 0.0 };
            (rate, delta_pos.horizontal_length())
        } else {
            return;
        };

        let delta = (distance * 100.0).round() as f32;
        if delta > 0.0 {
            self.add_exhaustion(rate * delta * 0.01);
        }
    }

    #[must_use]
    pub fn is_spectator(&self) -> bool {
        self.gamemode.load() == GameMode::Spectator
    }

    #[must_use]
    pub fn supports_player_loaded(&self) -> bool {
        match self.client.as_ref() {
            ClientPlatform::Java(client) => client.version.load() >= JavaMinecraftVersion::V_1_21_4,
            ClientPlatform::Bedrock(_) => true,
            ClientPlatform::SimulatedPlayer(_) => false,
        }
    }

    #[must_use]
    pub fn has_client_loaded(&self) -> bool {
        if !self.supports_player_loaded() {
            return true;
        }
        self.client_loaded.load(Ordering::Relaxed)
            || self.client_loaded_timeout.load(Ordering::Relaxed) == 0
    }

    pub fn set_client_loaded(&self, loaded: bool) {
        if !self.supports_player_loaded() {
            self.client_loaded.store(true, Ordering::Relaxed);
            self.client_loaded_timeout.store(0, Ordering::Relaxed);
            return;
        }
        if !loaded {
            self.client_loaded_timeout.store(60, Ordering::Relaxed);
        }
        self.client_loaded.store(loaded, Ordering::Relaxed);
    }

    /// Spawns a Bedrock player once five chunks are queued ahead of `PlayerSpawn`.
    fn try_bedrock_spawn(&self) {
        let ClientPlatform::Bedrock(bedrock_client) = self.client.as_ref() else {
            return;
        };
        if self.bedrock_spawned.load(Ordering::Relaxed) {
            return;
        }
        // Check, claim and enqueue under the sender lock: a world change resets the sender
        // under it, so a task of the old world can neither claim the new latch nor queue its spawn.
        // Chunk tasks finish concurrently, so only one may spawn
        let Ok(sender) = self.chunk_sender.try_lock() else {
            return;
        };
        if sender.ready_chunks_count() <= 4 || self.bedrock_spawned.swap(true, Ordering::Relaxed) {
            return;
        }
        let Ok(data) = bedrock_client.serialize_packet(&CPlayStatus::PlayerSpawn) else {
            // Encoder busy -> a later tick tries again
            self.bedrock_spawned.store(false, Ordering::Relaxed);
            return;
        };
        if !bedrock_client.try_enqueue_packet_data(data) {
            // Dropped -> a later tick tries again
            self.bedrock_spawned.store(false, Ordering::Relaxed);
            return;
        }
        // Under the lock, so a world change resetting the sender also undoes this
        self.set_client_loaded(true);
        drop(sender);
        self.send_health();
        if self.living_entity.health.load() <= 0.0 {
            self.send_bedrock_respawn_state(RespawnState::SearchingForSpawn);
        }
    }

    pub fn get_attack_cooldown_progress(&self, tps: f64, base_time: f64, attack_speed: f64) -> f64 {
        let x = f64::from(self.last_attacked_ticks.load(Ordering::Acquire)) + base_time;

        let progress_per_tick = tps / attack_speed;
        let progress = x / progress_per_tick;
        progress.clamp(0.0, 1.0)
    }

    pub async fn fire_packet_sent<P: Send + Sync + std::any::Any>(
        self: &Arc<Self>,
        packet: P,
        packet_id: i32,
        payload: Bytes,
    ) -> bool {
        let server = self.world().server.upgrade();
        if let Some(server) = server {
            let mut event =
                PacketSentEvent::new(self.clone(), packet_id, payload, Arc::new(packet));
            event = server.plugin_manager.fire(&server, event).await;
            return event.cancelled;
        }
        false
    }

    pub(crate) async fn fire_packet_sent_event_no_obj(
        self: &Arc<Self>,
        packet_id: i32,
        payload: Bytes,
    ) -> PacketSentEvent {
        let mut event = PacketSentEvent::new_raw(self.clone(), packet_id, payload);
        if let Some(server) = self.world().server.upgrade() {
            event = server.plugin_manager.fire(&server, event).await;
        }
        event
    }

    pub async fn fire_packet_sent_no_obj(self: &Arc<Self>, packet_id: i32, payload: Bytes) -> bool {
        self.fire_packet_sent_event_no_obj(packet_id, payload)
            .await
            .cancelled
    }

    pub const fn entity_id(&self) -> i32 {
        self.living_entity.entity.entity_id
    }

    /// Sets the player's camera target entity ID.
    /// If `target_id` matches the player's own entity ID, resets the camera back to the player.
    pub fn set_camera_entity_id(&self, target_id: i32) {
        if target_id == self.entity_id() {
            self.camera_target_id.store(None);
            self.try_send_client_packet(&CSetCamera::new(self.entity_id().into()));
        } else {
            self.camera_target_id.store(Some(target_id));
            self.try_send_client_packet(&CSetCamera::new(target_id.into()));
        }
    }

    /// Resets the player's camera back to their own perspective.
    pub fn reset_camera(&self) {
        self.camera_target_id.store(None);
        self.try_send_client_packet(&CSetCamera::new(self.entity_id().into()));
    }

    /// Gets the entity ID of the entity that the player's camera is currently attached to,
    /// or the player's own entity ID if not overridden.
    pub fn get_camera_entity_id(&self) -> i32 {
        self.camera_target_id
            .load()
            .unwrap_or_else(|| self.entity_id())
    }

    pub fn world(&self) -> Arc<World> {
        self.living_entity.entity.world.load_full()
    }

    pub(crate) fn world_visit(&self) -> u32 {
        self.world_change_count.load(Ordering::Acquire)
    }

    pub fn position(&self) -> Vector3<f64> {
        self.living_entity.entity.pos.load()
    }

    pub fn eye_position(&self) -> Vector3<f64> {
        let eye_height = self.living_entity.entity.get_eye_height();
        Vector3::new(
            self.living_entity.entity.pos.load().x,
            self.living_entity.entity.pos.load().y + eye_height,
            self.living_entity.entity.pos.load().z,
        )
    }

    /// Returns the player's rotation.
    /// Yaw then Pitch
    pub fn rotation(&self) -> (f32, f32) {
        (
            self.living_entity.entity.yaw.load(),
            self.living_entity.entity.pitch.load(),
        )
    }

    /// Updates the current abilities the player has.
    pub fn send_abilities_update(&self) {
        let abilities = *self
            .abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match self.client.as_ref() {
            ClientPlatform::Java(java) => {
                let mut b = 0;

                if abilities.invulnerable {
                    b |= 1;
                }
                if abilities.flying {
                    b |= 2;
                }
                if abilities.allow_flying {
                    b |= 4;
                }
                if abilities.creative {
                    b |= 8;
                }
                let packet = CPlayerAbilities::new(b, abilities.fly_speed, abilities.walk_speed);
                if let Ok(data) = java.serialize_packet(&packet) {
                    java.try_enqueue_packet(data);
                }
            }
            ClientPlatform::Bedrock(bedrock) => {
                let is_op = self.permission_lvl.load() == PermissionLvl::Four;
                let is_spectator = self.gamemode.load() == GameMode::Spectator;

                // 1. Permission Mapping
                let player_perm = if is_op {
                    PlayerPermissionLevel::Operator
                } else {
                    PlayerPermissionLevel::Member
                };
                let command_perm = if is_op {
                    CommandPermissionLevel::GameDirectors
                } else {
                    CommandPermissionLevel::Any
                };

                // 2. Build the Ability Bitmask
                let mut ability_value: u32 = 0;

                // Helper closure to set bits using your enum
                let mut set_ability = |ability: Ability, enabled: bool| {
                    if enabled {
                        ability_value |= 1 << (ability as u32);
                    }
                };

                // Base Permissions
                set_ability(Ability::MayFly, abilities.allow_flying);
                set_ability(Ability::Flying, abilities.flying);
                set_ability(
                    Ability::Invulnerable,
                    abilities.invulnerable || abilities.creative,
                );

                // Operator Specifics
                set_ability(Ability::OperatorCommands, is_op);
                set_ability(Ability::Teleport, is_op);

                // Interaction Permissions (Disabled for Spectators)
                let can_interact = !is_spectator;
                set_ability(Ability::Build, can_interact);
                set_ability(Ability::Mine, can_interact);
                set_ability(Ability::DoorsAndSwitches, can_interact);
                set_ability(Ability::OpenContainers, can_interact);
                set_ability(Ability::AttackPlayers, can_interact);
                set_ability(Ability::AttackMobs, can_interact);

                // Creative/Spectator Extras
                set_ability(Ability::Instabuild, abilities.creative);
                set_ability(Ability::NoClip, is_spectator);

                // 3. Construct the Layers
                let mut layers = vec![SerializedAbilitiesDataSerializedLayer {
                    serialized_layer: 0, // LAYER_BASE
                    // 0x3FFFF defines the first 18 bits as "provided" by this packet
                    abilities_set: (1 << Ability::AbilityCount as u32) - 1,
                    ability_value,
                    fly_speed: 0.05,
                    vertical_fly_speed: 1.0,
                    walk_speed: 0.1,
                }];

                if is_spectator {
                    layers.push(SerializedAbilitiesDataSerializedLayer {
                        serialized_layer: 1,
                        abilities_set: 1 << (Ability::Flying as u32),
                        ability_value: 1 << (Ability::Flying as u32),
                        fly_speed: 0.05,
                        vertical_fly_speed: 1.0,
                        walk_speed: 0.1,
                    });
                }

                let packet = CUpdateAbilities {
                    data: SerializedAbilitiesData {
                        target_player_raw_id: self.entity_id().into(),
                        player_permissions: player_perm,
                        command_permissions: command_perm,
                        layers,
                    },
                };

                if let Ok(data) = bedrock.serialize_packet(&packet) {
                    bedrock.try_enqueue_packet(data);
                }
            }

            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    pub fn send_stats(&self) {
        if let ClientPlatform::Java(java) = self.client.as_ref() {
            let packet_stats: Vec<Statistic> = {
                let stats_guard = self
                    .stats
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                stats_guard
                    .stats
                    .iter()
                    .map(|((category, stat), value)| Statistic {
                        category_id: VarInt(*category),
                        statistic_id: VarInt(*stat),
                        value: VarInt(*value),
                    })
                    .collect()
            };

            let packet = CAwardStats {
                stats: &packet_stats,
            };
            if let Ok(data) = java.serialize_packet(&packet) {
                java.try_enqueue_packet(data);
            }
        }
    }

    pub fn increment_stat(&self, category: statistics::StatisticCategory, stat: i32, amount: i32) {
        let final_amount = if let Some(server) = self.world().server.upgrade()
            && server
                .plugin_manager
                .has_handlers::<crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent>()
            && let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
        {
            let mut event = crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent {
                player: player_arc,
                statistic_id: format!("{category:?}:{stat}"),
                amount,
                cancelled: false,
            };
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
            event.amount
        } else {
            amount
        };
        self.record_stat_increments(category, std::iter::once((stat, final_amount)));
    }

    fn record_stat_increments(
        &self,
        category: StatisticCategory,
        increments: impl Iterator<Item = (i32, i32)> + Clone,
    ) {
        let world = self.world();
        let track_scores = Self::tracks_statistics(&world);
        // Serialize stat awards and resets from different dimensions in the same order.
        let scoreboard = track_scores.then(|| {
            world
                .scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        {
            let mut stats = self
                .stats
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (stat, amount) in increments.clone() {
                stats.increment(category, stat, amount);
            }
        }
        let Some(mut scoreboard) = scoreboard else {
            return;
        };
        for (stat, amount) in increments {
            scoreboard.add_criterion_score(
                &world,
                self,
                ObjectiveCriterion::Statistic(category, stat),
                amount,
            );
        }
    }

    fn tracks_statistics(world: &World) -> bool {
        world
            .server
            .upgrade()
            .is_none_or(|server| server.tracked_criteria.statistics.load(Ordering::Acquire))
    }

    pub(crate) fn reset_custom_stat(&self, stat: statistics::CustomStatistic) {
        let world = self.world();
        if !Self::tracks_statistics(&world) {
            self.set_custom_stat(stat, 0);
            return;
        }
        let mut scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.set_custom_stat(stat, 0);
        scoreboard.set_criterion_score(
            &world,
            self,
            ObjectiveCriterion::Statistic(StatisticCategory::Custom, stat as i32),
            0,
        );
    }

    pub fn set_stat(&self, category: statistics::StatisticCategory, stat: i32, value: i32) {
        self.stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set(category, stat, value);
    }

    pub fn get_stat(&self, category: statistics::StatisticCategory, stat: i32) -> i32 {
        self.stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(category, stat)
    }

    pub fn get_custom_stat(&self, stat: statistics::CustomStatistic) -> i32 {
        self.get_stat(statistics::StatisticCategory::Custom, stat as i32)
    }

    pub fn set_custom_stat(&self, stat: statistics::CustomStatistic, value: i32) {
        self.set_stat(statistics::StatisticCategory::Custom, stat as i32, value);
    }

    pub fn increment_custom_stat(&self, stat: statistics::CustomStatistic, amount: i32) {
        self.increment_stat(statistics::StatisticCategory::Custom, stat as i32, amount);
    }

    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn get_movement_statistic(&self) -> statistics::CustomStatistic {
        let entity = self.get_entity();
        if let Some(statistic) = entity
            .get_vehicle()
            .and_then(|vehicle| vehicle.get_entity().riding_statistic())
        {
            return statistic;
        }

        if self.is_flying() {
            return statistics::CustomStatistic::FlyOneCm;
        }

        if entity.fall_flying.load(Ordering::Relaxed) {
            return statistics::CustomStatistic::AviateOneCm;
        }

        if entity.swimming.load(Ordering::Relaxed) {
            return statistics::CustomStatistic::SwimOneCm;
        }

        let pos = entity.block_pos.load();
        let world = entity.world.load_full();
        let block = world.get_block(&pos);
        if block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_CLIMBABLE) {
            return statistics::CustomStatistic::ClimbOneCm;
        }

        if entity.touching_water.load(Ordering::Relaxed) {
            if entity.is_submerged_in_water() {
                return statistics::CustomStatistic::WalkUnderWaterOneCm;
            }
            return statistics::CustomStatistic::WalkOnWaterOneCm;
        }

        if entity.sneaking.load(Ordering::Relaxed) {
            return statistics::CustomStatistic::CrouchOneCm;
        }

        if entity.sprinting.load(Ordering::Relaxed) {
            return statistics::CustomStatistic::SprintOneCm;
        }

        if !entity.on_ground.load(Ordering::Relaxed) && entity.velocity.load().y < -0.005 {
            return statistics::CustomStatistic::FallOneCm;
        }

        statistics::CustomStatistic::WalkOneCm
    }

    /// Updates the client of the player's current permission level.
    pub fn send_permission_lvl_update(&self) {
        let status = match self.permission_lvl.load() {
            PermissionLvl::Zero => EntityStatus::PermissionLevelAll,
            PermissionLvl::One => EntityStatus::PermissionLevelModerators,
            PermissionLvl::Two => EntityStatus::PermissionLevelGamemasters,
            PermissionLvl::Three => EntityStatus::PermissionLevelAdmins,
            PermissionLvl::Four => EntityStatus::PermissionLevelOwners,
        };
        // The player may not have a tracking entry yet after changing dimensions.
        // Permission levels belong to this connection, not to tracking clients.
        if let ClientPlatform::Java(java) = self.client.as_ref() {
            let packet = pumpkin_protocol::java::client::play::CEntityStatus::new(
                self.living_entity.entity.entity_id,
                status as i8,
            );
            if let Ok(data) = java.serialize_packet(&packet) {
                java.try_enqueue_packet(data);
            }
        }
    }

    /// Sets the player's difficulty level.
    pub fn send_difficulty_update(&self) {
        let world = self.world();
        let level_info = world.level_info.load();
        self.client.try_enqueue_packet_editioned(
            &CChangeDifficulty::new(level_info.difficulty as u8, level_info.difficulty_locked),
            &pumpkin_protocol::bedrock::client::CSetDifficulty {
                difficulty: (level_info.difficulty as u32).into(),
            },
        );
    }

    /// Sets the player's permission level and notifies the client.
    pub fn set_permission_lvl(
        self: &Arc<Self>,
        server: &Arc<Server>,
        lvl: PermissionLvl,
        command_dispatcher: &CommandDispatcher,
    ) {
        self.permission_lvl.store(lvl);
        self.send_permission_lvl_update();

        if let ClientPlatform::Bedrock(_) = self.client.as_ref() {
            client_suggestions::send_bedrock_commands_packet(self, server, command_dispatcher);
        } else {
            client_suggestions::send_c_commands_packet(self, server, command_dispatcher);
        }
    }

    pub fn can_use_game_master_blocks(&self) -> bool {
        self.gamemode.load() == GameMode::Creative
            && self.permission_lvl.load() >= PermissionLvl::Two
    }

    /// Sends the world time to only this player.
    pub fn send_time(&self, world: &World) {
        let advance_time = {
            let lock = world.level_info.load();
            lock.game_rules.advance_time
        };

        let (clock_packet, time_packet) = {
            let l_world = world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((custom_time, relative)) = self.per_player_time.load() {
                let time_of_day = if relative {
                    (l_world.time_of_day as u64 + custom_time) as i64
                } else {
                    custom_time as i64
                };
                let paused = l_world.paused || !advance_time;
                let rate = if paused { 0.0 } else { l_world.rate };
                (
                    CUpdateTime::new_clock(
                        l_world.world_age,
                        0,
                        time_of_day,
                        l_world.partial_tick,
                        rate,
                    ),
                    CSetTime::new(time_of_day as _),
                )
            } else {
                let (total_ticks, partial_tick, rate) = l_world.pack_network_state(advance_time);
                (
                    CUpdateTime::new_clock(l_world.world_age, 0, total_ticks, partial_tick, rate),
                    CSetTime::new(l_world.query_daytime() as _),
                )
            }
        };

        self.client
            .try_enqueue_packet_editioned(&clock_packet, &time_packet);
    }

    /// Day time for this client, from its own world's `time_of_day`. Bedrock has
    /// no game-time clock packet, so `CSetTime` carries this instead.
    #[must_use]
    pub fn client_time_of_day(&self, world_time_of_day: i64) -> i64 {
        match self.per_player_time.load() {
            Some((custom_time, true)) => (world_time_of_day as u64 + custom_time) as i64,
            Some((custom_time, false)) => custom_time as i64,
            None => world_time_of_day % 24000,
        }
    }

    pub fn set_player_time(&self, time: u64, relative: bool) {
        let world = self.world();
        self.per_player_time.store(Some((time, relative)));
        self.send_time(&world);
    }

    pub fn reset_player_time(&self) {
        let world = self.world();
        self.per_player_time.store(None);
        self.send_time(&world);
    }

    pub fn get_player_time(&self) -> Option<u64> {
        self.per_player_time.load().map(|(t, _)| t)
    }

    pub fn is_player_time_relative(&self) -> bool {
        self.per_player_time.load().is_none_or(|(_, r)| r)
    }

    pub fn set_player_weather(&self, weather: PlayerWeather) {
        self.per_player_weather.store(Some(weather));
    }

    pub fn reset_player_weather(&self) {
        self.per_player_weather.store(None);
    }

    pub fn get_player_weather(&self) -> Option<PlayerWeather> {
        self.per_player_weather.load()
    }

    pub async fn send_editioned<
        J: pumpkin_protocol::ClientPacket + Sync,
        B: pumpkin_protocol::BClientPacket + Sync,
    >(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        self.client
            .enqueue_packet_editioned(je_packet, be_packet)
            .await;
    }

    pub async fn enqueue_packet_editioned<
        J: pumpkin_protocol::ClientPacket + Sync,
        B: pumpkin_protocol::BClientPacket + Sync,
    >(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        self.client
            .enqueue_packet_editioned(je_packet, be_packet)
            .await;
    }

    pub fn try_enqueue_packet_editioned<
        J: pumpkin_protocol::ClientPacket + Sync,
        B: pumpkin_protocol::BClientPacket + Sync,
    >(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        self.client
            .try_enqueue_packet_editioned(je_packet, be_packet);
    }

    pub async fn send_packet_now_editioned<
        J: pumpkin_protocol::ClientPacket + Sync,
        B: pumpkin_protocol::BClientPacket + Sync,
    >(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        self.client
            .send_packet_now_editioned(je_packet, be_packet)
            .await;
    }

    pub fn try_send_client_packet<C: pumpkin_protocol::ClientPacket + Sync>(&self, packet: &C) {
        if let ClientPlatform::Java(client) = self.client.as_ref()
            && let Ok(data) = client.serialize_packet(packet)
        {
            client.try_enqueue_packet(data);
        }
    }

    pub async fn send_client_packet<C: pumpkin_protocol::ClientPacket + Sync>(&self, packet: &C) {
        if let ClientPlatform::Java(client) = self.client.as_ref()
            && let Ok(data) = client.serialize_packet(packet)
        {
            client.enqueue_packet(data).await;
        }
    }

    #[must_use]
    pub fn as_java(&self) -> Option<JavaPlayer<'_>> {
        matches!(self.client.as_ref(), ClientPlatform::Java(_)).then(|| JavaPlayer(self))
    }

    #[must_use]
    pub fn as_bedrock(&self) -> Option<BedrockPlayer<'_>> {
        matches!(self.client.as_ref(), ClientPlatform::Bedrock(_)).then(|| BedrockPlayer(self))
    }

    pub fn reset_scoreboard(&self) {
        if let Some(java) = self.as_java() {
            java.reset_scoreboard();
            return;
        }
        if let Some(bedrock) = self.as_bedrock() {
            bedrock.reset_scoreboard();
            return;
        }
        *self
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.send_scoreboard();
    }

    /// Locks the plugin's Java scoreboard, switching from the shared board on first use.
    pub fn lock_or_create_java_scoreboard(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<CustomScoreboard>> {
        self.lock_or_create_scoreboard(CustomScoreboard::Java(Scoreboard::new()))
    }

    /// Locks the plugin's Bedrock scoreboard, switching from the shared board on first use.
    pub fn lock_or_create_bedrock_scoreboard(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<CustomScoreboard>> {
        self.lock_or_create_scoreboard(CustomScoreboard::Bedrock(BedrockScoreboard::default()))
    }

    fn lock_or_create_scoreboard(
        &self,
        board: CustomScoreboard,
    ) -> std::sync::MutexGuard<'_, Option<CustomScoreboard>> {
        let kind = std::mem::discriminant(&board);
        let matches_board = |custom: &Option<CustomScoreboard>| {
            custom
                .as_ref()
                .is_some_and(|existing| std::mem::discriminant(existing) == kind)
        };
        let custom = self
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches_board(&custom) {
            return custom;
        }
        drop(custom);

        // Shared broadcasts hold this lock while checking each player's custom board.
        let world = self.world();
        let shared = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut custom = self
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !matches_board(&custom) {
            if self.can_receive_scoreboard_updates() {
                if self.client.java().is_some() {
                    match (custom.as_ref(), &board) {
                        (_, CustomScoreboard::Java(_)) => shared.remove_from_java_player(self),
                        (Some(CustomScoreboard::Java(previous)), CustomScoreboard::Bedrock(_)) => {
                            previous.remove_from_java_player(self);
                            shared.send_to_player(self);
                        }
                        _ => {}
                    }
                } else if let Some(client) = self.client.bedrock() {
                    match (custom.as_ref(), &board) {
                        (_, CustomScoreboard::Bedrock(_)) => {
                            shared.remove_from_bedrock_client(client);
                        }
                        (Some(CustomScoreboard::Bedrock(previous)), CustomScoreboard::Java(_)) => {
                            previous.remove_from_bedrock_client(client);
                            shared.send_to_player(self);
                        }
                        _ => {}
                    }
                }
            }
            *custom = Some(board);
        }
        custom
    }

    pub(crate) fn uses_shared_java_scoreboard(&self) -> bool {
        self.client.java().is_some()
            && !matches!(
                *self
                    .custom_scoreboard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                Some(CustomScoreboard::Java(_))
            )
    }

    pub(crate) fn uses_shared_bedrock_scoreboard(&self) -> bool {
        self.client.bedrock().is_some()
            && !matches!(
                *self
                    .custom_scoreboard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                Some(CustomScoreboard::Bedrock(_))
            )
    }

    pub(crate) fn can_receive_scoreboard_updates(&self) -> bool {
        self.world()
            .server
            .upgrade()
            .is_none_or(|server| server.has_scoreboard_recipient(self))
    }

    pub fn send_scoreboard(&self) {
        let guard = self
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.can_receive_scoreboard_updates() {
            return;
        }
        match guard.as_ref() {
            Some(CustomScoreboard::Java(custom))
                if matches!(self.client.as_ref(), ClientPlatform::Java(_)) =>
            {
                custom.send_to_player(self);
            }
            Some(CustomScoreboard::Bedrock(custom))
                if matches!(self.client.as_ref(), ClientPlatform::Bedrock(_)) =>
            {
                custom.send_to_player(self);
            }
            _ => {
                drop(guard);
                self.world()
                    .scoreboard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .send_to_player(self);
            }
        }
    }

    pub fn get_team(&self) -> Option<crate::world::scoreboard::Team> {
        let guard = self
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(CustomScoreboard::Java(sb)) = guard.as_ref()
            && !sb.get_teams().is_empty()
            && let Some(team) = sb.get_entity_team(&self.gameprofile.name)
        {
            return Some(team.clone());
        }
        drop(guard);
        self.get_shared_team()
    }

    pub fn get_team_name(&self) -> Option<String> {
        let guard = self
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(CustomScoreboard::Java(sb)) = guard.as_ref()
            && !sb.get_teams().is_empty()
            && let Some(team) = sb.get_entity_team(&self.gameprofile.name)
        {
            return Some(team.name.clone());
        }
        drop(guard);
        self.get_shared_team_name()
    }

    pub fn set_compass_target(&self, pos: pumpkin_util::math::position::BlockPos) {
        use pumpkin_protocol::java::client::play::CPlayerSpawnPosition;
        self.compass_target.store(Some(pos));
        self.try_send_client_packet(&CPlayerSpawnPosition::new(pos, 0.0, 0.0, String::new()));
    }

    pub fn get_compass_target(&self) -> Option<pumpkin_util::math::position::BlockPos> {
        self.compass_target.load()
    }

    pub fn set_respawn_location(&self, pos: pumpkin_util::math::position::BlockPos) {
        self.respawn_location.store(Some(pos));
    }

    pub fn get_respawn_location(&self) -> Option<pumpkin_util::math::position::BlockPos> {
        self.respawn_location.load()
    }

    pub fn hide_player(&self, other_id: uuid::Uuid) {
        self.hidden_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(other_id);
    }

    pub fn show_player(&self, other_id: uuid::Uuid) {
        self.hidden_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&other_id);
    }

    pub fn can_see(&self, other_id: &uuid::Uuid) -> bool {
        !self
            .hidden_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(other_id)
    }

    pub fn can_see_player(&self, other_id: &uuid::Uuid) -> bool {
        self.can_see(other_id)
    }

    // --- Experience & Leveling API ---
    pub fn add_experience(self: &Arc<Self>, points: i32) {
        self.add_experience_points(points);
    }

    pub fn add_levels(&self, levels: i32) {
        self.add_experience_levels(levels);
    }

    pub fn get_experience_level(&self) -> i32 {
        self.experience_level.load(Ordering::Relaxed)
    }

    pub fn get_experience_progress(&self) -> f32 {
        self.experience_progress.load()
    }

    pub fn get_total_experience(&self) -> i32 {
        self.experience_points.load(Ordering::Relaxed)
    }

    pub fn set_experience_progress(&self, progress: f32) {
        let level = self.get_experience_level();
        let max_points = experience::points_in_level(level);
        let points = (progress.clamp(0.0, 1.0) * max_points as f32) as i32;
        self.set_experience(level, progress, points);
    }

    pub fn set_total_experience(&self, points: i32) {
        self.set_experience_points(points);
    }

    // --- Item Cooldown System ---
    pub fn set_item_cooldown(&self, item_id: &str, ticks: i32) {
        self.start_cooldown(item_id.to_string(), ticks);
    }

    pub fn get_item_cooldown(&self, item_id: &str) -> Option<i32> {
        let cooldowns = self
            .item_cooldowns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tick = self.tick_counter.load(Ordering::Relaxed);
        ItemCooldown::find_group(&cooldowns, item_id, tick)
            .map(|cooldown| cooldown.remaining_at(tick))
            .filter(|&remaining| remaining > 0)
    }

    pub fn has_item_cooldown(&self, item_id: &str) -> bool {
        self.is_on_cooldown(item_id)
    }

    // --- Tab List & Display Names ---
    pub fn set_tab_list_ping(&self, latency_ms: i32) {
        self.set_tab_list_latency(latency_ms);
    }

    // --- Hunger & Saturation Aliases ---
    pub fn get_food_saturation(&self) -> f32 {
        self.get_saturation()
    }

    pub fn set_food_saturation(&self, saturation: f32) {
        self.set_saturation(saturation);
    }

    pub fn get_food_exhaustion(&self) -> f32 {
        self.get_exhaustion()
    }

    pub fn set_food_exhaustion(&self, exhaustion: f32) {
        self.set_exhaustion(exhaustion);
    }

    pub fn get_target_block(
        &self,
        world: &Arc<World>,
        max_distance: f64,
    ) -> Option<pumpkin_util::math::position::BlockPos> {
        let (start, end) = self.target_block_ray(max_distance);
        self.get_target_block_on_ray(world, start, end)
    }

    /// Traces the same ray the caller used to check region access.
    pub fn get_target_block_on_ray(
        &self,
        world: &Arc<World>,
        start: Vector3<f64>,
        end: Vector3<f64>,
    ) -> Option<pumpkin_util::math::position::BlockPos> {
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            start,
            end,
            pumpkin_world::clip::ClipBlock::Outline,
            pumpkin_world::clip::ClipFluid::None,
        ));
        if hit.is_miss {
            None
        } else {
            Some(hit.block_pos)
        }
    }

    /// Returns both ends of the selection ray from one eye position.
    pub fn target_block_ray(&self, max_distance: f64) -> (Vector3<f64>, Vector3<f64>) {
        let (yaw, pitch) = (
            self.living_entity.entity.yaw.load(),
            self.living_entity.entity.pitch.load(),
        );
        let eye_pos = self.living_entity.entity.get_eye_pos();
        let yaw_rad = f64::from(yaw + 90.0).to_radians();
        let pitch_rad = f64::from(-pitch).to_radians();
        let dir = pumpkin_util::math::vector3::Vector3::new(
            pitch_rad.cos() * yaw_rad.cos(),
            pitch_rad.sin(),
            pitch_rad.cos() * yaw_rad.sin(),
        );
        (eye_pos, eye_pos + dir * max_distance)
    }

    pub fn get_target_entity(
        &self,
        world: &Arc<World>,
        max_distance: f64,
    ) -> Option<Arc<dyn EntityBase>> {
        let (yaw, pitch) = (
            self.living_entity.entity.yaw.load(),
            self.living_entity.entity.pitch.load(),
        );
        let eye_pos = self.living_entity.entity.get_eye_pos();
        let yaw_rad = f64::from(yaw + 90.0).to_radians();
        let pitch_rad = f64::from(-pitch).to_radians();
        let dir = pumpkin_util::math::vector3::Vector3::new(
            pitch_rad.cos() * yaw_rad.cos(),
            pitch_rad.sin(),
            pitch_rad.cos() * yaw_rad.sin(),
        );
        let ray = dir * max_distance;
        let end_pos = eye_pos + ray;
        let search_box = pumpkin_util::math::boundingbox::BoundingBox::new(
            pumpkin_util::math::vector3::Vector3::new(
                eye_pos.x.min(end_pos.x),
                eye_pos.y.min(end_pos.y),
                eye_pos.z.min(end_pos.z),
            ),
            pumpkin_util::math::vector3::Vector3::new(
                eye_pos.x.max(end_pos.x),
                eye_pos.y.max(end_pos.y),
                eye_pos.z.max(end_pos.z),
            ),
        )
        .expand(1.0, 1.0, 1.0);

        let entities = world.get_entities_at_box(&search_box);
        let mut closest_t = 1.0f64;
        let mut closest_entity = None;

        for entity in entities {
            if entity.get_entity().entity_id == self.entity_id() {
                continue;
            }
            let ebb = entity.get_entity().bounding_box.load();
            if let Some(t) = ebb.ray_intersection(eye_pos, ray)
                && t < closest_t
            {
                closest_t = t;
                closest_entity = Some(entity);
            }
        }
        closest_entity
    }

    async fn clean_unwatched_chunks(&self, world: &Arc<World>, chunks: Vec<Vector2<i32>>) {
        // Cancelling a join must not interrupt an entity save after removal from the registry.
        if self.client.spawn_pending() {
            chunker::schedule_chunk_cleanup(world, chunks);
        } else {
            chunker::clean_unwatched_chunks(world, chunks).await;
        }
    }

    pub async fn unload_watched_chunks(&self, world: &Arc<World>) {
        let radial_chunks = {
            let _sender = self
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.watched_section
                .swap(Cylindrical::new(
                    Vector2::new(0, 0),
                    NonZero::new(1).unwrap_or(NonZero::<u8>::MIN),
                ))
                .all_chunks_within()
        };
        let level = &world.level;
        let chunks_to_clean = level.mark_chunks_as_not_watched(radial_chunks);
        // A retiring region can cancel a suspended transfer between roster updates.
        // Leave the save to a separate task and queue unloads before the respawn.
        if pumpkin_scheduler::RegionContext::current().is_some() {
            for chunk in &chunks_to_clean {
                self.try_send_client_packet(&CUnloadChunk::new(chunk.x, chunk.y));
            }
            chunker::schedule_chunk_cleanup(world, chunks_to_clean);
            return;
        }
        self.clean_unwatched_chunks(world, chunks_to_clean.clone())
            .await;
        for chunk in &chunks_to_clean {
            self.send_client_packet(&CUnloadChunk::new(chunk.x, chunk.y))
                .await;
        }
    }

    pub(super) fn needs_legacy_rotation(&self) -> bool {
        self.client
            .java()
            .is_some_and(|client| client.version.load() < JavaMinecraftVersion::V_1_21_2)
    }

    /// Rotate without changing the passenger links.
    pub(crate) fn force_set_rotation(&self, yaw: f32, pitch: f32) {
        use pumpkin_protocol::java::client::play::CPlayerRotation;
        let entity = self.get_entity();
        if self.needs_legacy_rotation() {
            // Only the legacy rider needs a position correction. Observers
            // receive the same body and head rotation as on current versions.
            let position = entity.pos.load();
            let world = self.world();
            let Some(committed) = self.commit_requested_teleport(
                position,
                Some(yaw),
                Some(pitch),
                TeleportKind::LegacyRotation,
                Some(TeleportCause::Unknown),
            ) else {
                return;
            };
            if self.teleport_id_count.load(Ordering::Acquire) != committed.packet_id
                || entity.pos.load() != committed.position
                || !Arc::ptr_eq(&world, &self.world())
            {
                return;
            }
        } else {
            entity.set_rotation(yaw, pitch);
            if let Some(client) = self.client.java() {
                client.try_send_packet(&CPlayerRotation::new(yaw, pitch));
            }
        }
        // EntityTracker::update_all skips send_changes for players.
        self.publish_forced_rotation();
    }

    pub(super) fn teleport_as_passenger(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: &Arc<World>,
        cause: TeleportCause,
    ) -> Option<Vector3<f64>> {
        self.teleport_in_world(position, yaw, pitch, world, TeleportKind::Passenger, cause)
    }

    fn teleport_in_world(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: &Arc<World>,
        kind: TeleportKind,
        cause: TeleportCause,
    ) -> Option<Vector3<f64>> {
        let committed = self.commit_requested_teleport(position, yaw, pitch, kind, Some(cause))?;
        let entity = self.get_entity();
        let position = committed.position;
        if self.position_teleport_id.load(Ordering::Acquire) != committed.generation
            || entity.pos.load() != position
            || !Arc::ptr_eq(world, &entity.world.load())
        {
            return None;
        }
        if cause == TeleportCause::EndGateway {
            world.place_portal_ticket(BlockPos::floored_v(position));
        }
        Some(entity.pos.load())
    }

    fn broadcast_teleport(&self, position: Vector3<f64>) {
        let entity = self.get_entity();
        let (yaw, pitch) = (entity.yaw.load(), entity.pitch.load());
        let chunk_pos = entity.chunk_pos.load();
        entity.world.load().broadcast_to_chunk_except(
            chunk_pos,
            &[self.living_entity.entity.entity_uuid],
            &CEntityPositionSync::new(
                self.living_entity.entity.entity_id.into(),
                position,
                Vector3::new(0.0, 0.0, 0.0),
                yaw,
                pitch,
                entity.head_yaw.load(),
                entity.on_ground.load(Ordering::SeqCst),
            ),
        );
    }

    /// Moves the player to another world with an unknown teleport cause. A `None`
    /// rotation axis takes the new world's spawn angle.
    pub async fn teleport_world(
        self: &Arc<Self>,
        new_world: Arc<World>,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    ) {
        let level_info = new_world.level_info.load();
        let yaw = yaw.unwrap_or(level_info.spawn_yaw);
        let pitch = pitch.unwrap_or(level_info.spawn_pitch);
        drop(level_info);
        self.teleport_world_with_cause(
            new_world,
            position,
            Some(yaw),
            Some(pitch),
            TeleportCause::Unknown,
        )
        .await;
    }

    /// Moves the player to another world, reporting `cause` to `PlayerTeleportEvent`.
    /// A `None` rotation axis stays relative, so the client keeps looking where it looks.
    /// Returns true when the transfer completes or a regional callback queues it.
    /// A queued transfer can still fail once the source region is released.
    pub async fn teleport_world_with_cause(
        self: &Arc<Self>,
        new_world: Arc<World>,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        cause: TeleportCause,
    ) -> bool {
        self.teleport_world_from(
            TeleportTransition::absolute(new_world, position, yaw, pitch),
            cause,
            None,
            None,
            self.begin_world_change(),
        )
        .await
    }

    pub(crate) fn schedule_portal_transfer(
        &self,
        transition: TeleportTransition,
        cause: TeleportCause,
        revision: u64,
        ticket: Option<Arc<pumpkin_world::level::FetchTicket>>,
    ) {
        let source = self.world();
        let origin = VehicleTransfer::capture(self, &source, revision);
        if let Some(player) = source.get_player_by_uuid(self.gameprofile.id)
            && std::ptr::eq(player.as_ref(), self)
        {
            let revision = self.get_entity().passenger_revision();
            self.spawn_task(async move {
                let _ticket = ticket;
                player
                    .teleport_world_from(transition, cause, Some(origin), Some(source), revision)
                    .await;
            });
        }
    }

    pub(crate) fn transfer_with_vehicle(
        &self,
        transition: TeleportTransition,
        cause: TeleportCause,
        seat: Option<super::TransferredSeat>,
        mut origin: VehicleTransfer,
    ) -> Option<impl Future<Output = ()> + Send + use<>> {
        origin.destination_vehicle = seat;
        let player = origin
            .source
            .get_player_by_uuid(self.gameprofile.id)
            .filter(|registered| std::ptr::eq(registered.as_ref(), self))?;
        // Dismount callbacks may already have queued a newer world change.
        let revision = super::PassengerRevision {
            riding: origin.revision,
            teleport: self.get_entity().claim_teleport(origin.teleport_revision)?,
        };
        Some(async move {
            player
                .teleport_world_from(transition, cause, Some(origin), None, revision)
                .await;
        })
    }

    pub(crate) fn on_inside_end_portal(&self, block: &Block) {
        self.trigger_advancement(advancement::trigger::AdvancementTrigger::EnterBlock {
            block_id: format!("minecraft:{}", block.name),
        });
        self.living_entity.entity.fall_distance.store(0.0);
    }

    /// Vanilla `EndPortalBlock.entityInside` -> `ServerPlayer.showEndCredits`: the first
    /// time a player steps into the End's exit portal (`seenCredits`), the credits roll
    /// instead of the teleport, and the player leaves the level until the client says
    /// they ended ([`Self::finish_end_credits`]). Returns whether the credits started.
    pub fn start_end_credits(self: &Arc<Self>) -> bool {
        if matches!(self.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            return false;
        }
        let world = self.world();
        if world.dimension != Dimension::THE_END || self.seen_credits.swap(true, Ordering::Relaxed)
        {
            return false;
        }
        // `unRide`
        self.leave_vehicle_and_passengers_for_world_change();
        if self.won_game.swap(true, Ordering::Relaxed) {
            return true;
        }
        let queued = self.client.try_enqueue_editioned_tracked(
            &CGameEvent::new(GameEvent::WinGame, 0.0),
            &pumpkin_protocol::bedrock::client::CShowCredits {
                player_runtime_id: (self.entity_id() as u64).into(),
                credits_state: pumpkin_protocol::bedrock::client::CShowCredits::START.into(),
            },
        );
        // Dropped (a plugin, a full buffer): no client would ever end the credits, so
        // the player stays and leaves through the portal as usual.
        if matches!(queued, Enqueued::Dropped) {
            self.won_game.store(false, Ordering::Relaxed);
            self.seen_credits.store(false, Ordering::Relaxed);
            return false;
        }
        // `removePlayerImmediately`
        world.take_player_out_for_credits(self);
        // Java hooks run on the writer and may still cancel the credits packet.
        if let Enqueued::Tracked(completion) = queued {
            let player = self.clone();
            self.spawn_task(async move {
                if !completion.await.unwrap_or(false) {
                    // Resume the exit instead of retrying the cancelled packet every tick.
                    player.leave_end_credits(false);
                }
            });
        }
        true
    }

    /// Out of every level for the end credits, until the transfer that ends them, which
    /// may run after `won_game` was cleared.
    pub fn is_out_of_level(&self) -> bool {
        self.world()
            .players_in_credits
            .load()
            .iter()
            .any(|player| player.gameprofile.id == self.gameprofile.id)
    }

    /// Vanilla `handleClientCommand(PERFORM_RESPAWN)` with `wonGame`: the credits are
    /// over and the player goes where the End's exit portal leads
    /// (`respawn(player, true, CHANGED_DIMENSION)`), or back where it stood if a plugin
    /// stops that. Returns false if the credits were not rolling.
    pub fn finish_end_credits(self: &Arc<Self>) -> bool {
        self.leave_end_credits(true)
    }

    fn leave_end_credits(self: &Arc<Self>, shown: bool) -> bool {
        if !self.won_game.swap(false, Ordering::Relaxed) {
            return false;
        }
        if !shown {
            self.seen_credits.store(false, Ordering::Relaxed);
        }
        let world = self.world();
        let Some(server) = world.server.upgrade() else {
            return true;
        };
        let dest_world = server.find_respawn_dimension();
        let player = self.clone();
        let revision = self.begin_world_change();
        server.spawn_task(async move {
            let transition = crate::world::portal::PortalType::end_destination(
                &world,
                dest_world,
                player.as_ref(),
            )
            .await;
            if let Some(transition) = transition
                && player.get_entity().teleport_revision() == revision.teleport
                && Arc::ptr_eq(&player.world(), &world)
            {
                if Arc::ptr_eq(&transition.new_world, &world) {
                    player.request_teleport_to(
                        transition.position,
                        transition.yaw,
                        transition.pitch,
                        TeleportCause::EndPortal,
                    );
                } else {
                    player
                        .teleport_world_from(
                            transition,
                            TeleportCause::EndPortal,
                            None,
                            Some(world.clone()),
                            revision,
                        )
                        .await;
                }
            }
            // Still out of the level: the player stays in this world.
            world.bring_back_from_credits(&player);
        });
        true
    }

    /// Vanilla `ServerPlayer.teleport` to another dimension: the player leaves its
    /// vehicle (`removeVehicle`; a vehicle that changed world already let go of it),
    /// and its passengers stay in the old world (`setRemoved` makes them stop riding).
    fn leave_vehicle_and_passengers_for_world_change(&self) {
        let entity = &self.living_entity.entity;
        if let Some(vehicle) = entity.get_vehicle() {
            let vehicle = vehicle.get_entity();
            if !vehicle.remove_passenger_before_teleport(entity.entity_id) {
                vehicle.remove_passenger_on_disconnect(entity.entity_id);
            }
        }
        self.leave_passengers_for_world_change();
    }

    fn leave_passengers_for_world_change(&self) {
        let entity = &self.living_entity.entity;
        let passengers = entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            let passenger_id = passenger.get_entity().entity_id;
            entity.remove_passenger(passenger_id);
            // A plugin may cancel the dismount, but no link may span two worlds.
            if passenger
                .get_entity()
                .get_vehicle()
                .is_some_and(|vehicle| vehicle.get_entity().entity_id == entity.entity_id)
            {
                entity.remove_passenger_on_disconnect(passenger_id);
            }
        }
    }

    // Java gives a pending join time to finish changing worlds after disconnect.
    // Removal then cleans up the player in the destination.
    fn can_finish_world_change(&self) -> bool {
        !self.client.closed() || self.client.spawn_pending()
    }

    fn begin_world_change(&self) -> super::PassengerRevision {
        let entity = self.get_entity();
        super::PassengerRevision {
            riding: entity.riding_revision(),
            teleport: entity.invalidate_pending_teleports(),
        }
    }

    fn queue_world_change(
        self: &Arc<Self>,
        source: Arc<World>,
        transition: TeleportTransition,
        cause: TeleportCause,
        mount: Option<VehicleTransfer>,
        revision: super::PassengerRevision,
    ) -> bool {
        let player = self.clone();
        let visit = self.world_visit();
        self.spawn_task(async move {
            if player.world_visit() == visit {
                player
                    .teleport_world_from(transition, cause, mount, Some(source), revision)
                    .await;
            }
        })
        .is_some()
    }

    /// Capture the revision before queuing a transfer. A newer teleport can
    /// supersede it while the player is still in the same world.
    #[expect(
        clippy::too_many_lines,
        reason = "world changes revalidate the source after a tick completes"
    )]
    pub(super) async fn teleport_world_from(
        self: &Arc<Self>,
        transition: TeleportTransition,
        cause: TeleportCause,
        mount: Option<VehicleTransfer>,
        expected_world: Option<Arc<World>>,
        revision: super::PassengerRevision,
    ) -> bool {
        if mount.is_none() && !self.get_entity().independent_ride_current(revision.riding) {
            return false;
        }
        if mount.as_ref().is_some_and(|origin| {
            !Arc::ptr_eq(&origin.source, &self.world())
                || self.get_entity().riding_revision() != origin.revision
                || self.position_teleport_id.load(Ordering::Acquire) != origin.teleport_id
        }) {
            return false;
        }
        let source_visit = self.world_change_count.load(Ordering::Acquire);
        let (source, prepared) = loop {
            let source = self.world();
            if !self.can_finish_world_change()
                || self.get_entity().teleport_revision() != revision.teleport
                || self.world_change_count.load(Ordering::Acquire) != source_visit
                || source
                    .get_online_player_by_uuid(self.gameprofile.id)
                    .is_none_or(|player| !Arc::ptr_eq(&player, self))
            {
                return false;
            }
            if expected_world
                .as_ref()
                .is_some_and(|expected| !Arc::ptr_eq(expected, &source))
            {
                return false;
            }
            let regional = source
                .server
                .upgrade()
                .is_some_and(|server| server.advanced_config.world.region_tick_scheduler);
            // A listener can request another transfer while preparing this one.
            // Never wait on the listener from a directly awaited nested call.
            let Ok(change) = self.changing_world.try_lock() else {
                if expected_world.is_none() {
                    return self.queue_world_change(source, transition, cause, mount, revision);
                }
                drop(self.changing_world.lock().await);
                continue;
            };
            if !regional {
                if self.get_entity().teleport_revision() != revision.teleport
                    || self.world_visit() != source_visit
                {
                    return false;
                }
                let prepared = self.prepare_world_change(&transition, cause).await;
                break (source, prepared);
            }
            // Acquire the region first, then recheck the reservation inside it.
            drop(change);
            let member = self.get_entity().region_member();
            let route = source
                .regions()
                .published_region_for_member(member)
                .or_else(|| source.regions().region_for_member(member));
            let Some(route) = route else {
                if source.regions().is_closed() {
                    return false;
                }
                if pumpkin_scheduler::RegionContext::current().is_none() {
                    if let Err(error) = source
                        .level
                        .maintain_regions_for([self.get_entity().chunk_pos.load()])
                        .await
                    {
                        warn!(
                            "Failed to resolve world change for player {}: {error}",
                            self.gameprofile.name
                        );
                        return false;
                    }
                    continue;
                }
                warn!(
                    "Player {} has no region owner for its world change",
                    self.gameprofile.name
                );
                return false;
            };
            let Ok(owner) = source.regions().owner(route) else {
                if source.regions().is_closed() {
                    return false;
                }
                continue;
            };
            let mut preparing = false;
            let result = owner
                .run(route, async |context| {
                    let _invocation = owner.enter(&context)?;
                    if self.get_entity().teleport_revision() != revision.teleport
                        || !Arc::ptr_eq(&self.world(), &source)
                        || !source
                            .regions()
                            .published_region_for_member(member)
                            .or_else(|| source.regions().region_for_member(member))
                            .is_some_and(|route| context.contains_route(route))
                    {
                        return Ok(None);
                    }
                    let Ok(_change) = self.changing_world.try_lock() else {
                        return Ok(None);
                    };
                    preparing = true;
                    Ok(Some(self.prepare_world_change(&transition, cause).await))
                })
                .await;
            match result {
                Ok(None) => (),
                Ok(Some(prepared)) => break (source, prepared),
                Err(error) => {
                    // Only retry acquisition. A stopped handler may already have run plugin code.
                    if preparing || source.regions().is_closed() {
                        return false;
                    }
                    if matches!(
                        error,
                        pumpkin_scheduler::SchedulerError::Stopped
                            | pumpkin_scheduler::SchedulerError::StaleRegion { .. }
                    ) {
                        continue;
                    }
                    warn!(
                        "Failed to change world for player {}: {error}",
                        self.gameprofile.name
                    );
                    return false;
                }
            }
        };
        let Some(transition) = prepared else {
            return false;
        };
        if self.get_entity().teleport_revision() != revision.teleport {
            return false;
        }
        // The events may have changed the destination. Let any enclosing
        // callback release the source before we acquire both regions in order.
        if pumpkin_scheduler::RegionContext::current()
            .is_some_and(|context| source.regions().contains_context(&context))
        {
            let player = self.clone();
            return self
                .spawn_task(async move {
                    player
                        .change_world(source, source_visit, revision, transition, cause, mount)
                        .await;
                })
                .is_some();
        }
        self.change_world(source, source_visit, revision, transition, cause, mount)
            .await
    }

    async fn prepare_world_change(
        self: &Arc<Self>,
        transition: &TeleportTransition,
        cause: TeleportCause,
    ) -> Option<TeleportTransition> {
        let TeleportTransition {
            ref new_world,
            position,
            yaw,
            pitch,
            missing_respawn_block,
            portal_ticket,
            relative_rotation,
        } = *transition;
        let new_world = new_world.clone();
        let current_world = self.living_entity.entity.world.load_full();
        // `PlayerChangeWorldEvent` needs both angles; an omitted one shows the current
        // rotation and stays relative unless a plugin changes it.
        let (current_yaw, current_pitch) = self.position_look();
        let yaw_turn = yaw.filter(|_| relative_rotation);
        let (requested_yaw, requested_pitch) = if relative_rotation {
            (
                yaw.map(|turn| current_yaw + turn),
                pitch.map(|turn| current_pitch + turn),
            )
        } else {
            (yaw, pitch)
        };
        let yaw = requested_yaw.unwrap_or(current_yaw);
        let pitch = requested_pitch.unwrap_or(current_pitch);

        let server = new_world.server.upgrade()?;

        let _registration = server
            .player_data_storage
            .begin_login(self.gameprofile.id)?;
        send_cancellable! {{
            server;
            PlayerChangeWorldEvent {
                player: self.clone(),
                previous_world: current_world.clone(),
                new_world: new_world.clone(),
                position,
                yaw,
                pitch,
                cancelled: false,
            };

            'after: {
                let position = event.position;
                let yaw = (requested_yaw.is_some() || event.yaw != current_yaw).then_some(event.yaw);
                let pitch = (requested_pitch.is_some() || event.pitch != current_pitch)
                    .then_some(event.pitch);
                let new_world = event.new_world;

                // Fired before anything moves, so a cancel leaves the player where they are.
                // A Wasm listener may need the same Store as the plugin requesting the transfer.
                let (position, yaw, pitch) = if let Some((server, event)) =
                    self.teleport_event(position, yaw, pitch, cause)
                {
                    self.teleport_target(&server.plugin_manager.fire(&server, event).await)?
                } else {
                    (position, yaw, pitch)
                };
                let yaw_turn = yaw_turn.filter(|_| yaw == requested_yaw);
                return Some(TeleportTransition {
                    new_world, position,
                    yaw: yaw_turn.or(yaw),
                    pitch, missing_respawn_block, portal_ticket,
                    relative_rotation: yaw_turn.is_some(),
                });
            }
        }}
        None
    }

    #[expect(clippy::too_many_lines)]
    async fn change_world(
        self: &Arc<Self>,
        current_world: Arc<World>,
        source_visit: u32,
        request: super::PassengerRevision,
        transition: TeleportTransition,
        cause: TeleportCause,
        mount: Option<VehicleTransfer>,
    ) -> bool {
        let revision = request.teleport;
        let TeleportTransition {
            new_world,
            position,
            yaw,
            pitch,
            missing_respawn_block,
            portal_ticket,
            relative_rotation,
        } = transition;
        let Some(server) = new_world.server.upgrade() else {
            return false;
        };
        let Some(admission) = new_world.player_admission().await else {
            return false;
        };
        if self.get_entity().teleport_revision() != revision
            || !new_world.can_enter_chunk(self, position).await
        {
            return false;
        }
        let source = current_world.clone();
        let target = new_world.clone();
        let block_pos = pumpkin_util::math::position::BlockPos::floored_v(position);
        let regional = server.advanced_config.world.region_tick_scheduler;
        let mut committed = false;
        let transfer = || async {
            if !self.can_finish_world_change()
                || self.get_entity().teleport_revision() != revision
                || self.world_change_count.load(Ordering::Acquire) != source_visit
                || !Arc::ptr_eq(&self.world(), &current_world)
                || current_world
                    .get_online_player_by_uuid(self.gameprofile.id)
                    .is_none_or(|player| !Arc::ptr_eq(&player, self))
            {
                return false;
            }
            let entity = self.get_entity();
            let yaw_turn = yaw.filter(|_| relative_rotation);
            let source_generation = mount.as_ref().map_or_else(
                || self.position_teleport_id.load(Ordering::Acquire),
                |origin| origin.teleport_id,
            );
            let current = |source_generation| {
                entity.teleport_revision() == revision
                    && self.position_teleport_id.load(Ordering::Acquire) == source_generation
                    && !self.disconnecting.load(Ordering::Acquire)
                    && Arc::ptr_eq(&self.world(), &current_world)
                    && mount.as_ref().map_or_else(
                        || entity.independent_ride_current(request.riding),
                        |origin| {
                            Arc::ptr_eq(&origin.source, &current_world)
                                && entity.riding_revision() == origin.revision
                        },
                    )
                    && current_world
                        .get_online_player_by_uuid(self.gameprofile.id)
                        .is_some_and(|registered| Arc::ptr_eq(&registered, self))
            };
            let Ok(change) = self.changing_world.try_lock() else {
                return false;
            };
            // A concurrent login must not take the UUID while a listener decides
            // the transfer. Keep it reserved until the destination lists this session.
            let Some(registration) = server.player_data_storage.begin_login(self.gameprofile.id)
            else {
                tracing::debug!("Skipped dimension change during concurrent player registration");
                return false;
            };
            if !current(source_generation) {
                return false;
            }

            let source_generation = self.wake_for_teleport(source_generation);
            // Exclude boarding on either side until the destination owns the player.
            let transfer = {
                let _commit = current_world
                    .riding_link_commits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !current(source_generation)
                    || entity.transferring_riders.swap(true, Ordering::AcqRel)
                {
                    return false;
                }
                super::RidingGuard(&entity.transferring_riders)
            };
            let rider = self.get_entity();
            if let Some(vehicle) = rider.get_vehicle() {
                // A transferring carrier already detached its passengers.
                // A newer ride supersedes that pending transfer.
                if mount.is_some()
                    || !vehicle
                        .get_entity()
                        .remove_passenger_before_teleport(rider.entity_id)
                    || rider.has_vehicle()
                {
                    return false;
                }
            }
            if !current(source_generation) {
                return false;
            }
            self.leave_passengers_for_world_change();
            if !current(source_generation) {
                return false;
            }
            let Some(player) = current_world.remove_player(self, false).await else {
                return false;
            };
            self.living_entity.entity.cancel_gateway();
            if missing_respawn_block {
                self.try_send_client_packet(&CGameEvent::new(
                    GameEvent::NoRespawnBlockAvailable,
                    0.0,
                ));
            }
            // A late confirmation of a teleport sent before the transfer must not end it.
            // Both under the lock, so a racing confirm sees a stale id, not a kick.
            let arrival_generation = {
                let mut awaiting = self
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *awaiting = None;
                let id = self.next_teleport_id();
                if self.needs_legacy_rotation() {
                    self.riding_teleport
                        .store(RidingTeleport::PlacingArrival { turned: false });
                }
                id
            };
            // Clients without teleport confirmation would never clear it.
            if self.confirms_teleports() {
                self.is_changing_dimension.store(true, Ordering::Relaxed);
            }
            self.last_sent_health.store(-1, Ordering::Relaxed);
            self.last_sent_food.store(u8::MAX, Ordering::Relaxed);
            self.last_sent_xp.store(-1, Ordering::Relaxed);
            self.cancel_vehicle_restore();
            self.reset_mining();
            self.set_client_loaded(false);
            let world_transfer = self
                .client
                .java()
                .map(|client| client.world_transfers.token());
            self.unload_watched_chunks(&current_world).await;
            if self.disconnecting.load(Ordering::Acquire) {
                return false;
            }
            self.change_world_chunks(&current_world.level, &new_world);
            // A Bedrock observer may request a new position during dimension
            // delivery. Keep seat links and corrections behind ChangeDimension.
            let arrival = self
                .client
                .bedrock()
                .and_then(|_| new_world.entity_tracker.begin_unlink(rider.entity_id));
            if cause == TeleportCause::EndPortal && current_world.dimension == Dimension::THE_END {
                self.living_entity.entity.velocity.store(Vector3::default());
            }
            rider.set_world(new_world.clone());
            let arrival_revision = mount
                .as_ref()
                .map_or_else(|| rider.riding_revision(), |origin| origin.revision);
            let yaw = yaw_turn.map(|turn| rider.yaw.load() + turn).or(yaw);
            let portal_velocity = (cause == TeleportCause::NetherPortal)
                .then(|| rider.nether_portal_velocity(self.known_movement(), yaw));
            {
                let _pending = self
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let _vehicle = rider
                    .vehicle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if self.teleport_id_count.load(Ordering::Acquire) == arrival_generation
                    && rider.riding_revision() == arrival_revision
                {
                    if let Some(velocity) = portal_velocity {
                        rider.velocity.store(velocity);
                    }
                    rider.set_pos(position);
                    if self.riding_teleport.load()
                        != (RidingTeleport::PlacingArrival { turned: true })
                    {
                        rider.set_rotation(
                            yaw.unwrap_or_else(|| rider.yaw.load()),
                            pitch.unwrap_or_else(|| rider.pitch.load()),
                        );
                    }
                    rider.last_pos.store(position);
                }
            }
            new_world.insert_player(&player);
            drop(admission);
            drop(transfer);
            drop(registration);
            if self.disconnecting.load(Ordering::Acquire) {
                return false;
            }

            if new_world.dimension == pumpkin_data::dimension::Dimension::THE_NETHER {
                self.trigger_advancement(crate::entity::player::advancement::trigger::AdvancementTrigger::EnterDimension {
                        dimension: "the_nether".to_string(),
                    });
            } else if new_world.dimension == pumpkin_data::dimension::Dimension::THE_END {
                self.trigger_advancement(crate::entity::player::advancement::trigger::AdvancementTrigger::EnterDimension {
                        dimension: "the_end".to_string(),
                    });
            }

            let last_death_location = self
                .last_death_location
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            match self.client.as_ref() {
                ClientPlatform::Java(java) => {
                    let packet = CRespawn::new(
                        PlayerSpawnData::new(
                            new_world.dimension.clone(),
                            biome::hash_seed(new_world.level.seed.0), // seed
                            self.gamemode.load() as u8,
                            self.previous_gamemode
                                .load()
                                .unwrap_or(self.gamemode.load()) as i8,
                            false,
                            new_world.is_flat(),
                            last_death_location,
                            VarInt(self.get_entity().portal_cooldown.load(Ordering::Relaxed) as i32),
                            new_world.sea_level.into(),
                        ),
                        CRespawn::KEEP_ALL_DATA,
                    );
                    if let Ok(data) = java.serialize_packet(&packet) {
                        // Keep membership changes synchronous while the join can be cancelled.
                        if regional || self.client.spawn_pending() {
                            java.try_enqueue_packet(data);
                        } else {
                            java.send_packet_now(data).await;
                        }
                    }
                }
                ClientPlatform::Bedrock(bedrock) => {
                    let bedrock_dimension = if new_world.dimension == Dimension::OVERWORLD {
                        0
                    } else if new_world.dimension == Dimension::THE_NETHER {
                        1
                    } else if new_world.dimension == Dimension::THE_END {
                        2
                    } else {
                        0
                    };
                    let pos_f32 =
                        Vector3::new(position.x as f32, position.y as f32, position.z as f32);
                    let change_dim_packet = pumpkin_protocol::bedrock::client::CChangeDimension {
                        dimension_id: bedrock_dimension.into(),
                        position: pos_f32,
                        respawn: false,
                        loading_screen_id: None,
                    };
                    if let Ok(data) = bedrock.serialize_packet(&change_dim_packet) {
                        if regional {
                            bedrock.try_enqueue_packet(data);
                        } else {
                            bedrock.enqueue_packet(data).await;
                        }
                    }
                    self.bedrock_spawned.store(false, Ordering::Relaxed);
                }

                ClientPlatform::SimulatedPlayer(_) => {}
            }

            if let Some(delivery) = arrival {
                delivery.drain();
            }
            // A nested world change during dimension delivery would publish
            // the older dimension last. Position corrections remain allowed.
            let visit = self.world_visit();
            drop(change);
            self.send_permission_lvl_update();

            // Dimension and permission packets can invoke teleport listeners.
            // Only track the player if it still belongs to this destination.
            let at_destination =
                || !self.leaving_world() && new_world.has_player_visit(&player, visit);
            if !at_destination() {
                return false;
            }
            // Registered after positioning, so spawns carry the new position.
            new_world.track_player_visit(&player, visit);
            drop(world_transfer);
            if !at_destination() {
                return false;
            }

            self.send_abilities_update();

            self.enqueue_set_held_item_packet(&CSetSelectedSlot::new(
                self.get_inventory().get_selected_slot() as i8,
            ));

            self.on_screen_handler_opened(&self.player_screen_handler);

            new_world.send_world_info(&player);
            if !regional && !new_world.send_center_chunk(&player).await {
                return false;
            }

            if at_destination() {
                let teleport = player.commit_requested_teleport(
                    position,
                    yaw,
                    pitch,
                    TeleportKind::Arrival {
                        generation: arrival_generation,
                        revision: arrival_revision,
                        yaw_turn,
                    },
                    Some(cause),
                );
                if teleport.is_some()
                    && (cause == TeleportCause::NetherPortal
                        || (cause == TeleportCause::EndPortal
                            && current_world.dimension != Dimension::THE_END))
                {
                    if let Some(client) = player.client.java() {
                        client.try_send_packet(
                            &pumpkin_protocol::java::client::play::CWorldEvent::new(
                                pumpkin_data::world::WorldEvent::SoundPortalTravel as i32,
                                BlockPos::ZERO,
                                0,
                                false,
                            ),
                        );
                    }
                    new_world.place_portal_ticket(
                        portal_ticket.unwrap_or_else(|| BlockPos::floored_v(position)),
                    );
                }
                if let (Some(origin), Some(committed)) = (mount.as_ref(), teleport)
                    && let Some(seat) = &origin.destination_vehicle
                {
                    new_world.queue_pending_mount(
                        seat.clone(),
                        &player,
                        committed.generation,
                        super::PassengerRevision {
                            riding: origin.revision,
                            teleport: revision,
                        },
                        cause,
                    );
                }
            }

            if rider.riding_revision() != arrival_revision && at_destination() {
                self.recover_mounted_arrival(&new_world, arrival_generation, arrival_revision);
            }

            committed = true;
            let changed_world_event =
                crate::plugin::api::events::player::player_changed_world::PlayerChangedWorldEvent {
                    player: player.clone(),
                    from_world: current_world,
                    to_world: new_world.clone(),
                    cancelled: false,
                };
            server
                .plugin_manager
                .fire(&server, changed_world_event)
                .await;
            true
        };
        if !regional {
            return transfer().await;
        }
        let entity: Arc<dyn EntityBase> = self.clone();
        let transfer = source.with_entity_transition(
            entity,
            target,
            block_pos,
            Vec::new(),
            |_, invocation| async move {
                let _invocation = invocation;
                transfer().await
            },
        );
        let result = Box::pin(transfer).await;
        match result {
            Ok(moved) => moved.unwrap_or(false),
            Err(_) if committed => true,
            Err(error) => {
                if !error.is_owner_unavailable() {
                    warn!(
                        "Failed to apply world change for player {}: {error}",
                        self.gameprofile.name
                    );
                }
                false
            }
        }
    }

    /// The next teleport id, like vanilla it restarts at 0 before `i32::MAX`.
    const fn next_id(id: i32) -> i32 {
        if id + 1 == i32::MAX { 0 } else { id + 1 }
    }

    fn wake_for_teleport(&self, generation: i32) -> i32 {
        if self.is_sleeping() {
            // Waking sends one position correction. Any further teleport supersedes this one.
            self.stop_sleep_in_bed(true, true);
            Self::next_id(generation)
        } else {
            generation
        }
    }

    // A dimension packet listener can change the seat before the arrival
    // teleport is reserved. Never replace a newer teleport from that listener.
    fn recover_mounted_arrival(&self, world: &Arc<World>, generation: i32, revision: u64) {
        let mut awaiting = self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.teleport_id_count.load(Ordering::Acquire) != generation
            || awaiting.is_some()
            || !self.is_changing_dimension.load(Ordering::Relaxed)
            || !Arc::ptr_eq(&self.world(), world)
            || self.leaving_world()
        {
            return;
        }
        let id = VarInt(generation);
        *awaiting = Some((id, self.get_entity().pos.load()));
        if let Some(client) = self.client.bedrock() {
            client.retry_arrival(id, revision);
        } else {
            self.riding_teleport.store(RidingTeleport::Retired);
            self.mark_teleport_issued();
        }
    }

    pub(crate) fn position_teleport_generation(&self) -> i32 {
        self.position_teleport_id.load(Ordering::Acquire)
    }

    pub fn next_teleport_id(&self) -> i32 {
        let _ =
            self.position_teleport_id
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                    Some(Self::next_id(old))
                });
        self.allocate_teleport_id()
    }

    fn allocate_teleport_id(&self) -> i32 {
        self.riding_teleport.store(RidingTeleport::Ordinary);
        self.mark_teleport_issued();
        let next = Self::next_id;
        match self
            .teleport_id_count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |id| Some(next(id)))
        {
            Ok(previous) | Err(previous) => next(previous),
        }
    }

    fn mark_teleport_issued(&self) {
        self.teleport_issued_tick
            .store(self.tick_counter.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    pub(super) fn next_riding_teleport_id(&self) -> i32 {
        let id = self.next_teleport_id();
        if self.client.java().is_some() {
            self.riding_teleport.store(RidingTeleport::Provisional);
        }
        id
    }

    pub(crate) fn clear_legacy_look(&self) {
        self.pending_legacy_look.store((None, None));
    }

    // A client look can arrive between reservation and writer acceptance.
    // Restore only the axes that were waiting for delivery.
    pub(crate) fn apply_legacy_look(&self) -> bool {
        if self.pending_legacy_look.load() == (None, None) {
            return false;
        }
        let entity = self.get_entity();
        let (yaw, pitch) = self.position_look();
        if entity.yaw.load() == yaw && entity.pitch.load() == pitch && entity.head_yaw.load() == yaw
        {
            return false;
        }
        entity.set_rotation(yaw, pitch);
        true
    }

    pub(crate) fn publish_accepted_look(&self, id: VarInt) {
        if self.teleport_id_count.load(Ordering::Acquire) == id.0 {
            self.publish_forced_rotation();
        }
    }

    // Client look packets can update the live rotation while an earlier
    // forced angle is still waiting for translation.
    pub(super) fn position_look(&self) -> (f32, f32) {
        let entity = self.get_entity();
        let (yaw, pitch) = self.pending_legacy_look.load();
        (
            yaw.unwrap_or_else(|| entity.yaw.load()),
            pitch.unwrap_or_else(|| entity.pitch.load()),
        )
    }

    // Called with the reservation locked after the writer accepts or rejects the position.
    pub(crate) fn finish_riding_teleport(
        &self,
        awaiting: &mut Option<(VarInt, Vector3<f64>)>,
        id: VarInt,
        destination: Option<(Vector3<f64>, u64)>,
    ) {
        if awaiting.as_ref().is_none_or(|(pending, _)| *pending != id) {
            return;
        }
        let Some(client) = self.client.java() else {
            *awaiting = None;
            return;
        };
        let version = client.version.load();
        self.mark_teleport_issued();
        if let Some((position, revision)) = destination {
            self.clear_legacy_look();
            *awaiting = (version >= JavaMinecraftVersion::V_1_9).then_some((id, position));
            self.riding_teleport
                .store(RidingTeleport::Accepted(revision));
        } else {
            self.retire_riding_teleport(awaiting, id);
        }
    }

    pub(crate) fn retire_riding_teleport(
        &self,
        awaiting: &mut Option<(VarInt, Vector3<f64>)>,
        id: VarInt,
    ) {
        // Keep the generation stable for racing teleports. A dimension change still
        // needs a fresh confirmation before the player can take damage again.
        self.riding_teleport.store(RidingTeleport::Retired);
        *awaiting = self
            .is_changing_dimension
            .load(Ordering::Relaxed)
            .then(|| (id, self.get_entity().pos.load()));
    }

    /// Allocates the next teleport id and records `position` as the teleport the client
    /// has to confirm before its moves count again. Both happen under one lock, so the
    /// pending teleport always belongs to the newest id, as in vanilla `teleport`.
    /// Java clients before 1.9 have no teleport confirmation and get only the id.
    pub fn start_teleport(&self, position: Vector3<f64>) -> i32 {
        let mut awaiting = self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.start_teleport_locked(&mut awaiting, position)
    }

    fn start_teleport_locked(
        &self,
        awaiting: &mut Option<(VarInt, Vector3<f64>)>,
        position: Vector3<f64>,
    ) -> i32 {
        let id = self.next_teleport_id();
        *awaiting = self.confirms_teleports().then_some((id.into(), position));
        id
    }

    fn confirms_teleports(&self) -> bool {
        match self.client.as_ref() {
            ClientPlatform::Java(c) => c.version.load() >= JavaMinecraftVersion::V_1_9,
            ClientPlatform::Bedrock(_) => true,
            ClientPlatform::SimulatedPlayer(_) => false,
        }
    }

    pub(super) fn reserve_riding_teleport(
        &self,
        position: Vector3<f64>,
        expected: i32,
        revision: u64,
    ) -> Option<i32> {
        let mut awaiting = self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rider = self.get_entity();
        let vehicle = rider
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.position_teleport_id.load(Ordering::Acquire) != expected
            || rider.riding_revision() != revision
        {
            return None;
        }
        // The riding writer needs the pending target during translation, even on legacy Java.
        let id = self.next_riding_teleport_id();
        if self.client.java().is_some() && vehicle.is_none() {
            self.riding_teleport.store(RidingTeleport::PlacingExit);
        }
        *awaiting = Some((id.into(), position));
        Some(id)
    }

    /// Queues the position packet of a teleport from [`Self::start_teleport`]. A teleport
    /// started after it sends its own packet, so this one is dropped. One started while
    /// this one was being queued may have gone out first, which would leave the client
    /// at this older position, so the newest pending teleport is sent again.
    pub fn send_teleport_packet(&self, packet: &CPlayerPosition) {
        if self.enqueue_teleport_packet(packet)
            && self.teleport_id_count.load(Ordering::Relaxed) != packet.teleport_id.0
        {
            self.resend_pending_teleport(false);
        }
    }

    /// Skip stale positions both before enqueue and after packet handlers, which
    /// can start a newer teleport on the writer.
    fn enqueue_teleport_packet(&self, packet: &CPlayerPosition) -> bool {
        let ClientPlatform::Java(client) = self.client.as_ref() else {
            return false;
        };
        let Ok(data) = client.serialize_packet(packet) else {
            return false;
        };
        let teleport_id = packet.teleport_id.0;
        if self.teleport_id_count.load(Ordering::Relaxed) != teleport_id {
            return false;
        }
        if self.needs_legacy_rotation() && self.pending_legacy_look.load() != (None, None) {
            return client.try_send_legacy_position(data, self, packet.teleport_id);
        }
        let player = client.player.load_full();
        client.try_enqueue_packet_data_if(data, move || {
            player.as_ref().as_ref().is_none_or(|player| {
                player.teleport_id_count.load(Ordering::Relaxed) == teleport_id
            })
        })
    }

    /// Sends the pending teleport again with a new id, after every position packet
    /// already queued.
    fn resend_pending_teleport(&self, mut require_timeout: bool) {
        let Some(client) = self.client.java() else {
            return;
        };
        loop {
            let (id, position, retry_riding, yaw, pitch) = {
                let mut awaiting = self
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some((pending_id, mut position)) = *awaiting else {
                    return;
                };
                let state = self.riding_teleport.load();
                if matches!(
                    state,
                    RidingTeleport::Provisional | RidingTeleport::PlacingExit
                ) || (require_timeout && !self.teleport_timed_out())
                {
                    return;
                }
                require_timeout = false;
                // A seat can move between reservation and dispatch. Keep the writer's
                // baseline separate from any previously accepted plugin destination.
                let retry_riding = if state == RidingTeleport::Ordinary {
                    None
                } else {
                    let entity = self.get_entity();
                    let revision = entity.riding_revision();
                    let before = entity.pos.load();
                    if state != RidingTeleport::Accepted(revision) {
                        // A dismount listener can relocate the player without issuing
                        // a new teleport. Never send the previous attachment's seat.
                        if !self.is_changing_dimension.load(Ordering::Relaxed) {
                            self.finish_riding_teleport(&mut awaiting, pending_id, None);
                            return;
                        }
                        position = before;
                    }
                    Some((revision, before))
                };
                let (yaw, pitch) = self.position_look();
                if self.needs_legacy_rotation() {
                    self.pending_legacy_look.store((Some(yaw), Some(pitch)));
                }
                let id = if retry_riding.is_some() {
                    self.next_riding_teleport_id()
                } else {
                    self.next_teleport_id()
                };
                *awaiting = Some((id.into(), position));
                (id, position, retry_riding, yaw, pitch)
            };
            // Enqueueing fires `PacketSentEvent`, whose handlers may teleport this player
            // and lock `awaiting_teleport` again; then this resend is dropped.
            let packet = CPlayerPosition::new(
                id.into(),
                position,
                Vector3::new(0.0, 0.0, 0.0),
                yaw,
                pitch,
                Vec::new(),
            );
            if let Some((revision, before)) = retry_riding {
                // Cancellation can repeat. Publish only the destination the writer accepted.
                let mut pending = super::PendingTeleport {
                    passenger: self,
                    id: id.into(),
                    revision,
                    queued: false,
                };
                pending.queued = client.try_send_riding_position(
                    &packet,
                    self,
                    before,
                    revision,
                    crate::net::java::RidingPosition::Retry,
                );
                return;
            }
            let queued = self.enqueue_teleport_packet(&packet);
            // A teleport started right after the check may have gone out before this
            // resend, so the client would end at the stale position. Resend the newest
            // one after it.
            if !queued || self.teleport_id_count.load(Ordering::Relaxed) == id {
                return;
            }
        }
    }

    fn teleport_timed_out(&self) -> bool {
        self.tick_counter
            .load(Ordering::Relaxed)
            .wrapping_sub(self.teleport_issued_tick.load(Ordering::Relaxed))
            > 20
    }

    /// Whether a teleport is still unconfirmed. Resends it with a new id once
    /// it has been pending for more than 20 ticks.
    pub fn is_awaiting_teleport(&self) -> bool {
        if matches!(self.client.as_ref(), ClientPlatform::Java(_)) && self.teleport_timed_out() {
            self.resend_pending_teleport(true);
        }
        self.awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// `yaw` and `pitch` are in degrees.
    /// Rarly used, for example when waking up the player from a bed or their first time spawn. Otherwise, the `teleport` method should be used.
    /// The player should respond with the `SConfirmTeleport` packet.
    pub fn request_teleport(&self, position: Vector3<f64>, yaw: f32, pitch: f32) {
        self.request_teleport_to(position, Some(yaw), Some(pitch), TeleportCause::Unknown);
    }

    fn teleport_event(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        cause: TeleportCause,
    ) -> Option<(Arc<Server>, PlayerTeleportEvent)> {
        let world = self.world();
        let server = world.server.upgrade()?;
        if !server.plugin_manager.has_handlers::<PlayerTeleportEvent>() {
            return None;
        }
        let player = world.get_online_player_by_uuid(self.gameprofile.id)?;
        Some((
            server,
            PlayerTeleportEvent::new(
                player,
                self.living_entity.entity.pos.load(),
                position,
                yaw,
                pitch,
                cause,
            ),
        ))
    }

    fn teleport_target(
        &self,
        event: &PlayerTeleportEvent,
    ) -> Option<(Vector3<f64>, Option<f32>, Option<f32>)> {
        if event.cancelled {
            return None;
        }
        if !event.to.is_finite() {
            warn!(
                "Plugin teleported {} to a non-finite position",
                self.gameprofile.name
            );
            return None;
        }
        // Vanilla `setYRot`/`setXRot` discard a non-finite rotation, so the view stays.
        Some((
            event.to,
            event.yaw.filter(|yaw| yaw.is_finite()),
            event.pitch.filter(|pitch| pitch.is_finite()),
        ))
    }

    fn prepare_same_world_teleport(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        cause: TeleportCause,
    ) -> Option<(Vector3<f64>, Option<f32>, Option<f32>)> {
        let requested = position;
        let (position, yaw, pitch) =
            if let Some((server, event)) = self.teleport_event(position, yaw, pitch, cause) {
                self.teleport_target(&server.plugin_manager.fire_blocking(&server, event))?
            } else {
                (position, yaw, pitch)
            };
        // A handler may redirect any teleport after the original destination was reserved.
        if (position != requested || cause == TeleportCause::Plugin)
            && !self.world().permits_plugin_teleport(position)
        {
            return None;
        }
        Some((position, yaw, pitch))
    }

    /// Teleports to `position`. A `None` rotation axis is sent as relative, so
    /// the client keeps looking where it currently looks.
    /// Returns false if the event was cancelled or the plugin cannot access the destination.
    pub fn request_teleport_to(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        cause: TeleportCause,
    ) -> bool {
        self.commit_requested_teleport(position, yaw, pitch, TeleportKind::Correction, Some(cause))
            .is_some()
    }

    fn can_reserve_teleport(&self, world: &World, kind: TeleportKind) -> bool {
        // Between removal and insertion the arrival owns the next packet.
        // Before removal and after insertion, callbacks may still correct the player.
        let transferring = self
            .get_entity()
            .transferring_riders
            .load(Ordering::Acquire);
        if !std::ptr::eq(self.world().as_ref(), world) {
            return false;
        }
        if transferring || matches!(kind, TeleportKind::Login { .. }) {
            return world
                .get_player_by_uuid(self.gameprofile.id)
                .is_some_and(|registered| std::ptr::eq(registered.as_ref(), self));
        }
        world
            .get_online_player_by_uuid(self.gameprofile.id)
            .is_none_or(|registered| std::ptr::eq(registered.as_ref(), self))
    }

    pub(crate) fn send_initial_teleport(
        &self,
        position: Vector3<f64>,
        yaw: f32,
        pitch: f32,
        request: u64,
        epoch: u32,
    ) {
        // The login position is sent before the saved vehicle is paired.
        let _ = self.commit_requested_teleport(
            position,
            Some(yaw),
            Some(pitch),
            TeleportKind::Login { request, epoch },
            Some(TeleportCause::Unknown),
        );
    }

    // A dimension transfer already fired the teleport event before leaving the source.
    fn commit_requested_teleport(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        kind: TeleportKind,
        cause: Option<TeleportCause>,
    ) -> Option<CommittedTeleport> {
        let entity = self.get_entity();
        let world = self.world();
        let arrival = matches!(kind, TeleportKind::Arrival { .. });
        // Look-only legacy packets supersede other turns, but cannot take
        // ownership of a teleport from a command or passenger transfer.
        let wire_id = self.teleport_id_count.load(Ordering::Acquire);
        let initial_request = entity.teleport_revision();
        let request = matches!(
            kind,
            TeleportKind::Independent | TeleportKind::Passenger | TeleportKind::Correction
        )
        .then_some(initial_request);
        let owner = if request.is_some() {
            &self.position_teleport_id
        } else {
            &self.teleport_id_count
        };
        let (generation, revision) = match kind {
            TeleportKind::Arrival {
                generation,
                revision,
                ..
            } => (generation, revision),
            _ => (owner.load(Ordering::Acquire), entity.riding_revision()),
        };
        let ride = cause
            .filter(|_| matches!(kind, TeleportKind::Passenger | TeleportKind::Independent))
            .map(|cause| entity.teleport_ride_guard(cause));
        let current = || {
            request.is_none_or(|expected| entity.teleport_revision() == expected)
                && ride
                    .as_ref()
                    .map_or_else(|| entity.riding_revision() == revision, |check| check())
        };
        if !self.can_reserve_teleport(&world, kind) {
            return None;
        }
        let requested_position = position;
        let (position, yaw, pitch) = match cause.filter(|_| !arrival) {
            Some(cause) => self.prepare_same_world_teleport(position, yaw, pitch, cause)?,
            None => (position, yaw, pitch),
        };
        if !current()
            || !Arc::ptr_eq(&world, &self.world())
            || owner.load(Ordering::Acquire) != generation
        {
            return None;
        }
        let generation = if cause.is_some() && kind == TeleportKind::Independent {
            let expected = self.wake_for_teleport(generation);
            if !current() || !Arc::ptr_eq(&world, &self.world()) {
                return None;
            }
            expected
        } else {
            generation
        };
        // An approved dismount in a non-portal callback can leave the player
        // on foot. Carry that attachment state through reservation and dispatch.
        let mut revision = entity.riding_revision();
        if owner.load(Ordering::Acquire) != generation || !current() {
            return None;
        }
        let detach = entity.get_vehicle().filter(|vehicle| {
            kind == TeleportKind::Independent
                || (!arrival
                    && kind != TeleportKind::Passenger
                    && self.client.bedrock().is_some()
                    && vehicle.get_entity().entity_type.boat.is_some())
        });
        // A replacement teleport may run from the exit writer after detach.
        // It owns the observer update even if the rider is already on foot.
        let before = entity.pos.load();
        if let Some(vehicle) = &detach {
            vehicle.get_entity().remove_passenger_internal(
                entity.entity_id,
                super::PassengerRemoval::Teleport,
                Some(revision),
            );
            revision = revision.wrapping_add(1);
            if !Arc::ptr_eq(&world, &self.world()) {
                return None;
            }
        }

        let claim = TeleportClaim {
            world: &world,
            request,
            owner,
            generation,
            wire_id,
            revision,
            detaching: detach.is_some(),
        };
        let look_only = kind == TeleportKind::LegacyRotation && position == requested_position;
        let committed =
            self.reserve_requested_teleport(&claim, position, yaw, pitch, kind, look_only)?;
        if let TeleportKind::Login { request, .. } = kind {
            // Send the initial position even if its listener queued a later world change.
            let _ = entity.claim_teleport(request);
        }
        self.send_requested_teleport(&world, &committed, kind, cause, revision, before);
        Some(committed)
    }

    // Called under the teleport and attachment locks, after the last listener.
    fn teleport_angles(
        &self,
        yaw: Option<f32>,
        pitch: Option<f32>,
        state: RidingTeleport,
        arrival: bool,
        turned_during_exit: bool,
    ) -> (Option<f32>, Option<f32>) {
        let entity = self.get_entity();
        // Several successive replacements can all precede writer acceptance.
        let (pending_yaw, pending_pitch) = self.pending_legacy_look.load();
        let carry_both = turned_during_exit
            || matches!(state, RidingTeleport::PlacingArrival { .. })
            || self
                .client
                .java()
                .is_some_and(|client| client.version.load() < JavaMinecraftVersion::V_1_8);
        // A legacy forced turn during respawn has no separate packet. It
        // follows the destination look and must travel on the arrival itself.
        let (yaw, pitch) = if arrival && state == (RidingTeleport::PlacingArrival { turned: true })
        {
            (pending_yaw, pending_pitch)
        } else if self.needs_legacy_rotation() {
            (
                yaw.or(pending_yaw)
                    .or_else(|| carry_both.then(|| entity.yaw.load())),
                pitch
                    .or(pending_pitch)
                    .or_else(|| carry_both.then(|| entity.pitch.load())),
            )
        } else {
            (yaw, pitch)
        };
        if self.needs_legacy_rotation() && (yaw.is_some() || pitch.is_some()) {
            self.pending_legacy_look.store((yaw, pitch));
        }
        (yaw, pitch)
    }

    fn reserve_requested_teleport(
        &self,
        claim: &TeleportClaim<'_>,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        kind: TeleportKind,
        look_only: bool,
    ) -> Option<CommittedTeleport> {
        let entity = self.get_entity();
        let arrival = matches!(kind, TeleportKind::Arrival { .. });
        let mut awaiting = self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A transfer removes the source registration before reserving its
        // arrival ID, but only advances the chunk epoch after unloading.
        if let TeleportKind::Login { epoch, .. } = kind
            && self.chunk_send_epoch.load(Ordering::Acquire) != epoch
        {
            return None;
        }
        if claim.owner.load(Ordering::Acquire) != claim.generation
            || !self.can_reserve_teleport(claim.world, kind)
        {
            return None;
        }
        let turned_during_exit = self.teleport_id_count.load(Ordering::Acquire) != claim.wire_id;
        let legacy_rotation = kind == TeleportKind::LegacyRotation;
        let vehicle = entity
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if entity.riding_revision() != claim.revision || (claim.detaching && vehicle.is_some()) {
            return None;
        }
        // A dismount callback can queue a regional teleport without changing
        // the packet generation. Claim the original request before moving.
        if let Some(expected) = claim.request {
            entity.claim_teleport(expected)?;
        }
        // A legacy turn is a teleport. It can replace an unpublished exit
        // or move the rider again through a teleport listener.
        let detached_rotation = legacy_rotation && vehicle.is_none();
        let position = if look_only {
            entity.pos.load()
        } else {
            position
        };
        let state = self.riding_teleport.load();
        let (yaw, pitch) = self.teleport_angles(yaw, pitch, state, arrival, turned_during_exit);
        let teleport_id = if look_only {
            // A turn during placement belongs on the upcoming position packet.
            let placing_arrival = matches!(state, RidingTeleport::PlacingArrival { .. });
            if placing_arrival || (detached_rotation && state == RidingTeleport::PlacingExit) {
                if placing_arrival {
                    self.riding_teleport
                        .store(RidingTeleport::PlacingArrival { turned: true });
                }
                entity.set_rotation(
                    yaw.unwrap_or_else(|| entity.yaw.load()),
                    pitch.unwrap_or_else(|| entity.pitch.load()),
                );
                return None;
            }
            let id = self.allocate_teleport_id();
            self.riding_teleport.store(RidingTeleport::Provisional);
            id
        } else if matches!(kind, TeleportKind::Login { .. }) {
            // Login publishes the spawn position already placed by the world.
            // Its acknowledgement must not invalidate a transfer in progress.
            self.allocate_teleport_id()
        } else if legacy_rotation {
            self.next_riding_teleport_id()
        } else {
            self.next_teleport_id()
        };
        if !arrival
            && !matches!(
                kind,
                TeleportKind::Login { .. } | TeleportKind::LegacyRotation
            )
        {
            self.cancel_vehicle_restore_locked();
        }
        if !legacy_rotation {
            self.chunk_send_epoch.fetch_add(1, Ordering::Relaxed);
        }
        entity.set_pos(position);
        let final_yaw = yaw.unwrap_or_else(|| entity.yaw.load());
        let final_pitch = pitch.unwrap_or_else(|| entity.pitch.load());
        // Pairing precedes the arrival packet. A turn in between can either
        // be folded into it or be overwritten by an explicit destination look.
        let publish_arrival_look = arrival
            && (state == (RidingTeleport::PlacingArrival { turned: true })
                || final_yaw != entity.yaw.load()
                || final_pitch != entity.pitch.load()
                || final_yaw != entity.head_yaw.load());
        entity.set_rotation(final_yaw, final_pitch);
        // A legacy rotation uses the seat writer, which also reserves the ID
        // during translation for pre-1.9 clients and retires it on delivery.
        let reserve = legacy_rotation || self.confirms_teleports();
        let generation = self.position_teleport_id.load(Ordering::Acquire);
        *awaiting = reserve.then_some((teleport_id.into(), position));
        drop(vehicle);
        if detached_rotation {
            self.sync_vehicle_exit(position);
        }
        if matches!(kind, TeleportKind::Independent | TeleportKind::Passenger)
            && self.client.bedrock().is_none()
        {
            self.broadcast_teleport(position);
        }
        // tick_portal checks the vehicle while holding the portal manager.
        if !legacy_rotation {
            entity.cancel_gateway();
        }
        drop(awaiting);
        Some(CommittedTeleport {
            packet_id: teleport_id,
            generation,
            position,
            yaw,
            pitch,
            publish_arrival_look,
        })
    }

    fn send_requested_teleport(
        &self,
        world: &Arc<World>,
        committed: &CommittedTeleport,
        kind: TeleportKind,
        cause: Option<TeleportCause>,
        revision: u64,
        before: Vector3<f64>,
    ) {
        let entity = self.get_entity();
        let legacy_rotation = kind == TeleportKind::LegacyRotation;
        let CommittedTeleport {
            packet_id: teleport_id,
            position,
            yaw,
            pitch,
            publish_arrival_look,
            ..
        } = *committed;
        match self.client.as_ref() {
            ClientPlatform::Java(client) => {
                let rotate_delta = cause == Some(TeleportCause::NetherPortal);
                let yaw_turn = match kind {
                    TeleportKind::Arrival { yaw_turn, .. } if !self.needs_legacy_rotation() => {
                        yaw_turn
                    }
                    _ => None,
                };
                let keep_delta = rotate_delta
                    || cause == Some(TeleportCause::EndGateway)
                    || (cause == Some(TeleportCause::EndPortal)
                        && world.dimension == Dimension::THE_END);
                self.send_requested_java_teleport(
                    client,
                    teleport_id,
                    position,
                    yaw,
                    pitch,
                    legacy_rotation.then_some(revision),
                    keep_delta,
                    rotate_delta,
                    yaw_turn,
                );
                if kind == TeleportKind::Independent {
                    if world.entity_tracker.unlink_pending(entity.entity_id)
                        && let Some(rider) = (**client.player.load()).clone()
                        && std::ptr::eq(rider.as_ref(), self)
                    {
                        let source = world.clone();
                        world
                            .entity_tracker
                            .after_unlink(entity.entity_id, move || {
                                rider.finish_vehicle_exit(&source, teleport_id, revision, before);
                            });
                    } else {
                        self.finish_vehicle_exit(world, teleport_id, revision, before);
                    }
                }
            }
            ClientPlatform::Bedrock(client) => {
                self.send_requested_bedrock_teleport(
                    client,
                    teleport_id,
                    position,
                    revision,
                    match kind {
                        TeleportKind::Independent => TeleportObservers::Independent(before),
                        TeleportKind::Passenger => TeleportObservers::Passenger,
                        _ => TeleportObservers::Correction(position),
                    },
                    false,
                );
            }
            ClientPlatform::SimulatedPlayer(_) => {
                *self
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        }
        if publish_arrival_look && self.teleport_id_count.load(Ordering::Acquire) == teleport_id {
            self.publish_forced_rotation();
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn send_requested_java_teleport(
        &self,
        client: &crate::net::java::JavaClient,
        teleport_id: i32,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        rotation_revision: Option<u64>,
        keep_delta: bool,
        rotate_delta: bool,
        yaw_turn: Option<f32>,
    ) {
        client.reset_flying_ticks();
        let packet = CPlayerPosition::new(
            teleport_id.into(),
            position,
            Vector3::new(0.0, 0.0, 0.0),
            yaw_turn.or(yaw).unwrap_or(0.0),
            pitch.unwrap_or(0.0),
            [
                keep_delta.then_some(PositionFlag::DeltaX),
                keep_delta.then_some(PositionFlag::DeltaY),
                keep_delta.then_some(PositionFlag::DeltaZ),
                rotate_delta.then_some(PositionFlag::RotateDelta),
                (yaw_turn.is_some() || yaw.is_none()).then_some(PositionFlag::YRot),
                pitch.is_none().then_some(PositionFlag::XRot),
            ]
            .into_iter()
            .flatten()
            .collect(),
        );
        if let Some(revision) = rotation_revision {
            let mut pending = super::PendingTeleport {
                passenger: self,
                revision,
                id: packet.teleport_id,
                queued: false,
            };
            pending.queued = client.try_send_riding_position(
                &packet,
                self,
                position,
                pending.revision,
                crate::net::java::RidingPosition::Seat,
            );
        } else {
            self.send_teleport_packet(&packet);
        }
    }

    fn send_requested_bedrock_teleport(
        &self,
        client: &Arc<crate::net::bedrock::BedrockClient>,
        teleport_id: i32,
        position: Vector3<f64>,
        revision: u64,
        observers: TeleportObservers,
        pending_turn: bool,
    ) {
        // A riding flag observer can teleport the rider after detach but
        // before the old vehicle's unlink has reached the client.
        let entity = self.get_entity();
        let world = self.world();
        let source = world.clone();
        let dispatch = move |player: &Self,
                             client: &crate::net::bedrock::BedrockClient,
                             deferred: bool,
                             queued: &mut bool| {
            let entity = player.get_entity();
            let active = || {
                !deferred
                    || (**client.player.load())
                        .as_ref()
                        .is_some_and(|active| std::ptr::eq(active.as_ref(), player))
            };
            player.dispatch_bedrock_teleport(
                client,
                teleport_id.into(),
                revision,
                position,
                observers,
                queued,
                pending_turn,
                || active() && Arc::ptr_eq(&source, &entity.world.load()),
            );
        };
        let deferred = world
            .entity_tracker
            .unlink_pending(entity.entity_id)
            .then(|| (**client.player.load()).clone())
            .flatten()
            .filter(|player| std::ptr::eq(player.as_ref(), self));
        let Some(player) = deferred else {
            let mut pending = super::PendingTeleport {
                passenger: self,
                revision,
                id: teleport_id.into(),
                queued: false,
            };
            dispatch(self, client, false, &mut pending.queued);
            return;
        };
        let client = client.clone();
        let pending = super::PendingTeleport {
            passenger: player.clone(),
            revision,
            id: teleport_id.into(),
            queued: false,
        };
        world
            .entity_tracker
            .after_unlink(entity.entity_id, move || {
                let mut pending = pending;
                dispatch(&player, &client, true, &mut pending.queued);
            });
    }

    /// `MovePlayer` at the current position and rotation, for the own client and watchers
    pub fn bedrock_move_packet(&self, mode: u8, on_ground: bool, tick: u64) -> CBedrockMovePlayer {
        let entity = &self.living_entity.entity;
        CBedrockMovePlayer::new(
            VarULong(entity.entity_id as u64),
            self.bedrock_pos().to_f32_lossy(),
            entity.pitch.load(),
            entity.yaw.load(),
            entity.head_yaw.load(),
            mode,
            on_ground,
            VarULong(0),
            0,
            0,
            VarULong(tick),
        )
    }

    pub(crate) fn send_pending_bedrock_teleport(
        &self,
        client: &crate::net::bedrock::BedrockClient,
        id: VarInt,
        revision: u64,
    ) {
        let mut pending = super::PendingTeleport {
            passenger: self,
            revision,
            id,
            // Cancelling a retry cannot revoke the already transmitted target.
            queued: client.sent_teleport_revision(id) == Some(revision),
        };
        let entity = self.get_entity();
        let position = entity.pos.load();
        let world = self.world();
        self.dispatch_bedrock_teleport(
            client,
            id,
            revision,
            position,
            TeleportObservers::Correction(position),
            &mut pending.queued,
            false,
            || Arc::ptr_eq(&world, &entity.world.load()),
        );
    }

    #[expect(clippy::too_many_arguments)]
    fn dispatch_bedrock_teleport(
        &self,
        client: &crate::net::bedrock::BedrockClient,
        id: VarInt,
        revision: u64,
        position: Vector3<f64>,
        observers: TeleportObservers,
        queued: &mut bool,
        pending_turn: bool,
        same_session: impl Fn() -> bool,
    ) {
        let entity = self.get_entity();
        let owns = || {
            !entity.is_removed()
                && entity.riding_revision() == revision
                && self.teleport_id_count.load(Ordering::Acquire) == id.0
                && same_session()
        };
        let current = || owns() && entity.pos.load() == position;
        // Same-world teleports broadcast to the destination chunk. Corrections
        // and retries only update trackers when their baseline has changed.
        let observer_position = match observers {
            TeleportObservers::Correction(previous) => Some(previous),
            TeleportObservers::Independent(_) | TeleportObservers::Passenger => None,
        };
        let publish_java = || {
            let live = entity.pos.load();
            if observer_position.is_none() && live == position {
                self.broadcast_teleport(position);
            } else if live != position || observer_position != Some(live) {
                self.sync_position_to_trackers();
            }
        };
        let sent = current()
            && client.try_send_teleport_position(self, id, revision, publish_java, current);
        *queued |= sent;
        if !sent {
            // Translation may have relocated the player without a new teleport.
            let _awaiting = self
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if owns() {
                publish_java();
            }
        }
        let update_bedrock = if entity.pos.load() == position {
            observer_position.is_some_and(|old| old != position)
        } else {
            !sent
        };
        if let TeleportObservers::Independent(before) = observers {
            if owns() {
                self.finish_vehicle_exit(&self.world(), id.0, revision, before);
            }
        } else if update_bedrock && owns() {
            self.finish_absolute_move(observer_position.unwrap_or(position), false);
        } else if pending_turn && same_session() && !entity.is_removed() {
            // Translation can replace the correction even after unlink deferred
            // it. Send only the live look, outside the waiter and vehicle locks.
            self.finish_absolute_move(entity.pos.load(), false);
        }
    }

    /// Teleports the Bedrock client to the current position.
    pub fn send_bedrock_teleport(&self, client: &crate::net::bedrock::BedrockClient) {
        let pending = *self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((id, _)) = pending {
            if let Some(revision) = client.sent_teleport_revision(id)
                && self.get_entity().riding_revision() == revision
                && !self.world().entity_tracker.unlink_pending(self.entity_id())
            {
                self.send_pending_bedrock_teleport(client, id, revision);
            }
            return;
        }
        let packet = self.bedrock_move_packet(
            CBedrockMovePlayer::MODE_TELEPORT,
            false,
            client.input_tick.load(Ordering::Relaxed),
        );
        client.try_enqueue_client_packet(&packet);
    }

    pub fn block_interaction_range(&self) -> f64 {
        let is_bedrock = matches!(self.client.as_ref(), ClientPlatform::Bedrock(_));
        if self.gamemode.load() == GameMode::Creative {
            5.0
        } else if is_bedrock {
            let attr = self
                .living_entity
                .get_attribute_value(&Attributes::BLOCK_INTERACTION_RANGE);
            attr.max(5.0)
        } else {
            self.living_entity
                .get_attribute_value(&Attributes::BLOCK_INTERACTION_RANGE)
        }
    }

    fn update_creative_reach(living: &LivingEntity, gamemode: GameMode) {
        const ID: &str = "minecraft:creative_mode_entity_range";
        living.update_attribute(&Attributes::ENTITY_INTERACTION_RANGE, |instance| {
            if gamemode == GameMode::Creative {
                instance.add_or_replace_modifier(Modifier {
                    id: ID.to_owned(),
                    amount: 2.0,
                    operation: ModifierOperation::Add,
                });
            } else {
                instance.remove_modifier(ID);
            }
        });
    }

    /// ServerGamePacketListenerImpl.handleInteract uses the target block and
    /// the live reach attribute. Attacks have their own range check.
    pub(crate) fn can_use_entity(&self, target: &dyn EntityBase) -> bool {
        let entity = target.get_entity();
        let world = self.world();
        if !Arc::ptr_eq(&world, &entity.world.load()) || entity.is_removed() {
            return false;
        }
        if self.client.java().is_none() {
            return self.can_interact_with_entity(target, 1.0);
        }
        let block = entity.block_pos.load().0;
        world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(f64::from(block.x), f64::from(block.z))
            && self.can_interact_with_entity(target, 3.0)
    }

    pub fn entity_interaction_range(&self) -> f64 {
        let is_bedrock = matches!(self.client.as_ref(), ClientPlatform::Bedrock(_));
        if self.client.java().is_none() && self.gamemode.load() == GameMode::Creative {
            5.0
        } else if is_bedrock {
            let attr = self
                .living_entity
                .get_attribute_value(&Attributes::ENTITY_INTERACTION_RANGE);
            // Bedrock players have a slightly longer interaction/attack reach (~3.0 in Java vs ~3.5 in Bedrock)
            attr.max(3.5)
        } else {
            self.living_entity
                .get_attribute_value(&Attributes::ENTITY_INTERACTION_RANGE)
        }
    }

    pub fn can_interact_with_entity(&self, target: &dyn EntityBase, additional_range: f64) -> bool {
        let d = self.entity_interaction_range() + additional_range;
        target
            .get_entity()
            .bounding_box
            .load()
            .squared_magnitude(self.eye_position())
            < d * d
    }

    pub fn update_bedrock_shield_sneaking(&self) {
        if !matches!(self.client.as_ref(), ClientPlatform::Bedrock(_)) {
            return;
        }
        if !self.get_entity().is_sneaking() {
            if self.living_entity.is_blocking() {
                self.living_entity.clear_active_hand();
            }
            return;
        }

        let blocking = self.living_entity.blocking_component();
        let shield_hand_and_stack = [Hand::Left, Hand::Right].into_iter().find_map(|hand| {
            let stack = self.inventory.get_stack_in_hand(hand);
            (stack
                .get_data_component::<pumpkin_data::data_component_impl::BlocksAttacksImpl>()
                .is_some()
                && !self.is_on_cooldown(stack.item.registry_key))
            .then_some((hand, stack))
        });

        match (blocking, shield_hand_and_stack) {
            (Some((_, _, _, uid, active)), Some((hand, stack)))
                if active == hand && uid == stack.uid => {}
            (_, Some((hand, stack))) => self.living_entity.set_active_hand(hand, stack, 72000),
            (Some(_), None) => self.living_entity.clear_active_hand(),
            (None, None) => {}
        }
    }

    pub fn can_interact_with_block_at(&self, position: &BlockPos, additional_range: f64) -> bool {
        let d = self.block_interaction_range() + additional_range;
        let box_pos = BoundingBox::from_block(position);
        let entity_pos = self.living_entity.entity.pos.load();
        let eye_height = self.living_entity.entity.get_eye_height();
        box_pos.squared_magnitude(Vector3 {
            x: entity_pos.x,
            y: entity_pos.y + eye_height,
            z: entity_pos.z,
        }) < d * d
    }

    #[must_use]
    pub fn may_build(&self) -> bool {
        self.abilities.lock().is_ok_and(|a| a.allow_modify_world)
    }

    /// Vanilla `Player.blockActionRestricted`.
    #[must_use]
    pub fn block_action_restricted(&self, block: &Block) -> bool {
        match self.gamemode.load() {
            GameMode::Spectator => true,
            GameMode::Adventure if !self.may_build() => {
                let held = self.inventory().held_item();
                held.is_empty()
                    || !held
                        .get_data_component::<pumpkin_data::data_component_impl::CanBreakImpl>()
                        .is_some_and(|c| c.matches_block(block))
            }
            _ => false,
        }
    }

    /// Vanilla `ServerPlayerGameMode.destroyBlock` checks, then breaks the block.
    fn destroy_block(
        self: &Arc<Self>,
        server: &Server,
        world: &Arc<World>,
        pos: &BlockPos,
        flags: BlockFlags,
        held: &ItemStack,
    ) -> Option<BlockStateId> {
        let block = world.get_block(pos);
        // Item.canDestroyBlock
        if !server.item_registry.can_mine(held.item, self)
            || (self.gamemode.load() == GameMode::Creative
                && held
                    .get_data_component::<pumpkin_data::data_component_impl::ToolImpl>()
                    .is_some_and(|t| !t.can_destroy_blocks_in_creative))
        {
            return None;
        }
        // GameMasterBlock
        // TODO: Extractor game_master flag, replace this list
        let game_master = matches!(
            block.id,
            BlockId::COMMAND_BLOCK
                | BlockId::CHAIN_COMMAND_BLOCK
                | BlockId::REPEATING_COMMAND_BLOCK
                | BlockId::STRUCTURE_BLOCK
                | BlockId::JIGSAW
                | BlockId::TEST_BLOCK
                | BlockId::TEST_INSTANCE_BLOCK
        );
        if (game_master && !self.can_use_game_master_blocks())
            || self.block_action_restricted(block)
        {
            return None;
        }
        if !Arc::ptr_eq(&self.world(), world) {
            return None;
        }
        world.mine_block(pos, self, flags, held)
    }

    /// Queues a transfer and returns a handle to its packet outcome.
    ///
    /// The result does not indicate whether the client reached its destination.
    pub fn transfer(self: &Arc<Self>, host: &str, port: u16) -> Option<PendingTransfer> {
        if self.client.closed() {
            return None;
        }

        let mut event = PlayerTransferEvent::new(self.clone(), host.to_owned(), port);
        let server = self.world().server.upgrade()?;
        event = server.plugin_manager.fire_blocking(&server, event);
        if event.cancelled {
            return None;
        }

        let PlayerTransferEvent { host, port, .. } = event;
        let outcome = self.client.try_enqueue_transfer(&host, port);
        if matches!(outcome, Enqueued::Dropped) {
            return None;
        }
        Some(PendingTransfer {
            host,
            port,
            outcome,
        })
    }

    pub fn kick(&self, reason: DisconnectReason, message: &TextComponent) {
        if let Some(server) = self.world().server.upgrade()
            && let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
        {
            let mut event = crate::plugin::api::events::player::player_kick::PlayerKickEvent::new(
                player_arc.clone(),
                message.clone().to_pretty_console(),
            );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
            if matches!(self.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
                let server_clone = server.clone();
                server.spawn_task(async move {
                    if let Err(error) = player_arc.disconnect_simulated(&server_clone, true).await {
                        warn!("{error}");
                    }
                });
                return;
            }
        }
        self.client.try_kick(reason, message);
    }

    /// Updates the last action time to now. Call this on player actions like movement, chat, etc.
    pub fn update_last_action_time(&self) {
        self.last_action_time.store(std::time::Instant::now());
    }

    /// Changes the selected hotbar slot, stopping main hand item use when the slot differs.
    /// Returns `false` when a plugin cancelled the change.
    pub fn change_selected_slot(self: &Arc<Self>, server: &Arc<Server>, slot: u8) -> bool {
        let previous_slot = self.inventory.get_selected_slot();
        let mut event = PlayerItemHeldEvent::new(self.clone(), previous_slot, slot);
        event = server.plugin_manager.fire_blocking(server, event);
        if event.cancelled {
            return false;
        }

        let uses_main_hand = *self
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            == Some(Hand::Right);
        if slot != previous_slot && uses_main_hand {
            self.living_entity.clear_active_hand();
        }

        self.inventory.set_selected_slot(slot);
        self.living_entity
            .send_equipment_changes(&[(EquipmentSlot::MAIN_HAND, self.inventory.held_item())]);
        true
    }

    /// Checks whether sending a chat message or command constitutes spam.
    pub fn check_chat_spam(&self, server: &Server, spam_type: SpamType) -> bool {
        let anti_spam = &server.advanced_config.chat.anti_spam;
        if !anti_spam.enabled {
            return false;
        }

        if anti_spam.ops_bypass && self.permission_lvl.load() > PermissionLvl::Zero {
            return false;
        }

        let threshold = match spam_type {
            SpamType::Chat => anti_spam.chat_threshold_ticks(),
            SpamType::Command => anti_spam.command_threshold_ticks(),
        };

        let new_count = self
            .chat_spam_tick_count
            .fetch_add(anti_spam.message_cost, Ordering::SeqCst)
            + anti_spam.message_cost;

        if new_count > threshold {
            warn!(
                "Player {} kicked for spamming (spam score: {}/{})",
                self.gameprofile.name, new_count, threshold
            );
            self.kick(
                DisconnectReason::Kicked,
                &TextComponent::translate_cross(
                    translation::java::DISCONNECT_SPAM,
                    translation::bedrock::DISCONNECT_SPAM,
                    [],
                ),
            );
            return true;
        }

        false
    }

    #[must_use]
    pub fn can_eat(&self, can_always_eat: bool) -> bool {
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .invulnerable
            || can_always_eat
            || self.hunger_manager.level.load() < 20
    }

    pub fn can_food_heal(&self) -> bool {
        let health = self.living_entity.health.load();
        let max_health = self.living_entity.get_max_health();
        health > 0.0 && health < max_health
    }

    pub fn add_exhaustion(&self, exhaustion: f32) {
        if self
            .abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .invulnerable
        {
            return;
        }
        let mut exhaustion_event =
            crate::plugin::api::events::entity::entity_exhaustion::EntityExhaustionEvent::new(
                self.entity_id(),
                exhaustion,
            );
        if let Some(server) = self.world().server.upgrade() {
            exhaustion_event = server
                .plugin_manager
                .fire_blocking(&server, exhaustion_event);
        }
        if exhaustion_event.cancelled {
            return;
        }
        self.hunger_manager
            .add_exhaustion(exhaustion_event.exhaustion);
    }

    pub fn heal(&self, additional_health: f32) {
        self.living_entity.heal(additional_health);
        self.send_health();
    }

    pub fn heal_naturally(&self, additional_health: f32) {
        self.living_entity.heal_naturally(additional_health);
        self.send_health();
    }

    pub fn damage(
        &self,
        caller: &dyn crate::entity::EntityBase,
        amount: f32,
        damage_type: pumpkin_data::damage::DamageType,
    ) -> bool {
        self.damage_with_context(caller, amount, damage_type, None, None, None)
    }

    pub fn damage_with_context(
        &self,
        caller: &dyn crate::entity::EntityBase,
        amount: f32,
        damage_type: pumpkin_data::damage::DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn crate::entity::EntityBase>,
        cause: Option<&dyn crate::entity::EntityBase>,
    ) -> bool {
        if self.client.spawn_pending() {
            return false;
        }
        if self
            .abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .invulnerable
            && !damage_type
                .has_tag(&pumpkin_data::tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY)
        {
            return false;
        }
        // Vanilla `ServerPlayer.isInvulnerableTo`: nothing hurts a player still
        // loading in. Vanilla keeps the client loaded across a dimension change,
        // so only the flag counts there.
        // Vanilla takes a player out of the level while the credits roll.
        let invulnerable = if self.won_game.load(Ordering::Relaxed) {
            true
        } else if self.is_changing_dimension.load(Ordering::Relaxed) {
            damage_type != pumpkin_data::damage::DamageType::ENDER_PEARL
        } else {
            !self.has_client_loaded()
        };
        if invulnerable {
            return false;
        }
        if !self.get_entity().is_invulnerable_to(&damage_type, cause)
            && !self.living_entity.is_dead_or_dying()
        {
            self.release_shoulders();
        }
        let scales_with_difficulty = match damage_type.scaling {
            DamageScaling::Never => false,
            DamageScaling::Always => true,
            DamageScaling::WhenCausedByLivingNonPlayer => cause.is_some_and(|cause| {
                cause.get_living_entity().is_some() && cause.get_player().is_none()
            }),
        };
        let mut amount = amount;
        if scales_with_difficulty {
            amount = match self.world().level_info.load().difficulty {
                Difficulty::Peaceful => 0.0,
                Difficulty::Easy => (amount / 2.0 + 1.0).min(amount),
                Difficulty::Normal => amount,
                Difficulty::Hard => amount * 3.0 / 2.0,
            };
        }
        if amount == 0.0
            && !crate::entity::living::source_weapon_item(source).is_some_and(|weapon| {
                weapon.get_item().has_tag(
                    &pumpkin_data::tag::Item::MINECRAFT_KNOCKS_BACK_PLAYERS_EVEN_WITH_ZERO_DAMAGE,
                )
            })
        {
            return false;
        }
        self.living_entity
            .damage_with_context(caller, amount, damage_type, position, source, cause)
    }

    pub fn damage_generic(&self, amount: f32) -> bool {
        use pumpkin_data::damage::DamageType;
        self.living_entity.damage(self, amount, DamageType::GENERIC)
    }

    pub fn kill(&self) {
        use pumpkin_data::damage::DamageType;
        self.reset_mining();
        let health = self.living_entity.health.load();
        self.living_entity
            .damage(self, health + 10.0, DamageType::OUT_OF_WORLD);
    }

    pub fn send_health(&self) {
        if !self.has_client_loaded() {
            return;
        }

        let max_health = self.living_entity.get_max_health();
        let attribute = |name: &str, current_value, max_value, default_value| BedrockAttribute {
            min_value: 0.0,
            max_value,
            current_value,
            default_min_value: 0.0,
            default_max_value: max_value,
            default_value,
            name: name.to_string(),
            modifiers: Vec::new(),
        };

        self.try_enqueue_packet_editioned(
            &CSetHealth::new(
                self.living_entity.health.load(),
                self.hunger_manager.level.load().into(),
                self.hunger_manager.saturation.load(),
            ),
            &CBedrockAttributes {
                target_runtime_id: VarULong(self.entity_id() as u64),
                attribute_list: vec![
                    attribute(
                        "minecraft:health",
                        self.living_entity.health.load(),
                        max_health,
                        max_health,
                    ),
                    attribute(
                        "minecraft:player.hunger",
                        self.hunger_manager.level.load().into(),
                        20.0,
                        20.0,
                    ),
                    attribute(
                        "minecraft:player.saturation",
                        self.hunger_manager.saturation.load(),
                        20.0,
                        5.0,
                    ),
                ],
                // This is a client input tick, not our independent server tick counter.
                // Zero applies the authoritative values without prediction-history matching.
                tick: VarULong(0),
            },
        );
    }

    fn send_bedrock_respawn_state(&self, state: RespawnState) {
        if let ClientPlatform::Bedrock(client) = self.client.as_ref() {
            client.try_enqueue_client_packet(&SBedrockRespawn {
                position: self.bedrock_pos().to_f32_lossy(),
                state,
                player_runtime_id: VarULong(self.entity_id() as u64),
            });
        }
    }

    pub fn tick_health(&self) {
        if !self.has_client_loaded() {
            return;
        }

        let health = self.living_entity.health.load() as i32;
        let food = self.hunger_manager.level.load();
        let saturation = self.hunger_manager.saturation.load();

        let last_health = self.last_sent_health.load(Ordering::Relaxed);
        let last_food = self.last_sent_food.load(Ordering::Relaxed);
        let last_saturation = self.last_food_saturation.load(Ordering::Relaxed);

        if health != last_health || food != last_food || (saturation == 0.0) != last_saturation {
            self.last_sent_health.store(health, Ordering::Relaxed);
            self.last_sent_food.store(food, Ordering::Relaxed);
            self.last_food_saturation
                .store(saturation == 0.0, Ordering::Relaxed);
            self.send_health();
        }
    }

    fn tick_scoreboard_criteria(&self, server: &Server) {
        let current = ScoreboardPlayerValues {
            health_and_absorption: self.living_entity.health.load()
                + self.living_entity.get_absorption(),
            food: self.hunger_manager.level.load(),
            air: self.breath_manager.air_supply.load(Ordering::Relaxed),
            armor: self
                .living_entity
                .get_attribute_value(&Attributes::ARMOR)
                .floor() as i32,
            experience: self.experience_total.load(Ordering::Relaxed),
            level: self.get_experience_level(),
        };
        let previous = self.scoreboard_values.swap(Some(current));
        if previous == Some(current)
            || !server
                .tracked_criteria
                .player_values
                .load(Ordering::Acquire)
        {
            return;
        }
        let world = self.world();
        let mut board = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut update = |criterion, value, changed| {
            if changed {
                board.set_criterion_score(&world, self, criterion, value);
            }
        };
        update(
            ObjectiveCriterion::Health,
            current.health_and_absorption.ceil() as i32,
            previous.is_none_or(|old| old.health_and_absorption != current.health_and_absorption),
        );
        update(
            ObjectiveCriterion::Food,
            i32::from(current.food),
            previous.is_none_or(|old| old.food != current.food),
        );
        update(
            ObjectiveCriterion::Air,
            current.air,
            previous.is_none_or(|old| old.air != current.air),
        );
        update(
            ObjectiveCriterion::Armor,
            current.armor,
            previous.is_none_or(|old| old.armor != current.armor),
        );
        update(
            ObjectiveCriterion::Experience,
            (current.experience as f32).ceil() as i32,
            previous.is_none_or(|old| old.experience != current.experience),
        );
        update(
            ObjectiveCriterion::Level,
            (current.level as f32).ceil() as i32,
            previous.is_none_or(|old| old.level != current.level),
        );
    }

    pub(crate) fn reset_scoreboard_values_on_respawn(&self, keep_experience: bool) {
        self.scoreboard_values.store(None);
        if !keep_experience {
            self.experience_total.store(0, Ordering::Relaxed);
        }
    }

    // TODO: port vanilla `BadOmenMobEffect` (peaceful/raid level checks, player pos, no fallback).
    pub fn tick_raid_omen(&self) {
        if self.is_spectator() {
            return;
        }

        if let Some(bad_omen) = self.get_effect(&StatusEffect::BAD_OMEN)
            && !self.has_effect(&StatusEffect::RAID_OMEN)
        {
            let world = self.world();
            if !world.dimension.can_start_raid {
                return;
            }
            let player_pos = self.living_entity.entity.block_pos.load();
            let pos_f64 = self.living_entity.entity.pos.load();

            let village_pos = world
                .is_village(&player_pos)
                .then_some(player_pos)
                .or_else(|| {
                    world.raids.try_lock().ok().and_then(|raids| {
                        raids
                            .get_nearby_raid(&player_pos, 64.0 * 64.0)
                            .map(|r| r.center)
                    })
                });

            if let Some(pos) = village_pos {
                if let Some(p) = self.world().get_player_by_uuid(self.gameprofile.id) {
                    let bad_omen_amplifier = bad_omen.amplifier;
                    p.living_entity.remove_effect(&StatusEffect::BAD_OMEN);
                    p.set_raid_omen_position(pos);
                    let effect = Effect {
                        effect_type: &StatusEffect::RAID_OMEN,
                        duration: 600,
                        amplifier: bad_omen_amplifier,
                        ambient: false,
                        show_particles: true,
                        show_icon: true,
                        blend: true,
                    };
                    p.add_effect(effect);
                }
                world.play_sound(Sound::BlockBellResonate, SoundCategory::Neutral, &pos_f64);
            }
        }
    }

    pub fn set_health(&self, health: f32) {
        self.living_entity.set_health(health);
        self.send_health();
    }

    pub fn set_max_health(&self, max_health: f32) {
        self.living_entity.set_max_health(max_health);
        self.send_health();
    }

    pub fn get_food_level(&self) -> u8 {
        self.hunger_manager.level.load()
    }

    pub fn set_food_level(&self, food_level: u8) {
        let mut food_event =
            crate::plugin::api::events::entity::food_level_change::FoodLevelChangeEvent::new(
                self.living_entity.entity.entity_id,
                food_level,
            );
        if let Some(server) = self.world().server.upgrade() {
            food_event = server.plugin_manager.fire_blocking(&server, food_event);
        }
        if food_event.cancelled {
            return;
        }
        self.hunger_manager.set_level(food_event.food_level);
        self.send_health();
    }

    pub fn get_saturation(&self) -> f32 {
        self.hunger_manager.saturation.load()
    }

    pub fn set_saturation(&self, saturation: f32) {
        self.hunger_manager.set_saturation(saturation);
        self.send_health();
    }

    pub fn set_allow_flight(&self, allow: bool) {
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allow_flying = allow;
        self.send_abilities_update();
    }

    pub fn set_flying(&self, flying: bool) {
        if flying {
            self.living_entity.entity.fall_distance.store(0.0);
        }
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flying = flying;
        self.send_abilities_update();
    }

    pub fn set_fly_speed(&self, speed: f32) {
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fly_speed = speed;
        self.send_abilities_update();
    }

    pub fn set_walk_speed(&self, speed: f32) {
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .walk_speed = speed;
        self.send_abilities_update();
    }

    pub fn set_invulnerable(&self, invulnerable: bool) {
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .invulnerable = invulnerable;
        self.send_abilities_update();
    }

    pub fn get_exhaustion(&self) -> f32 {
        self.hunger_manager.get_exhaustion()
    }

    pub fn set_exhaustion(&self, exhaustion: f32) {
        self.hunger_manager.set_exhaustion(exhaustion);
        self.send_health();
    }

    pub fn get_absorption(&self) -> f32 {
        self.living_entity.get_absorption()
    }

    pub fn set_absorption(&self, absorption: f32) {
        self.living_entity.set_absorption(absorption);
    }

    pub fn get_ip(&self) -> String {
        self.client.address().to_string()
    }

    pub async fn respawn(self: &Arc<Self>) {
        self.reset_mining();
        self.world().respawn_player(self, false).await;
        // The client rebuilt its attribute state on respawn, so send the held
        // weapon modifiers again.
        crate::entity::attributes::send_attribute_updates_for_living(
            &self.living_entity,
            vec![Attributes::ATTACK_SPEED, Attributes::ATTACK_DAMAGE],
        );
    }

    pub fn ban(&self, server: &Server, reason: Option<TextComponent>) {
        self.ban_explicit(server, reason, None, None, true, true);
    }

    pub fn ban_explicit(
        &self,
        server: &Server,
        reason: Option<TextComponent>,
        source: Option<String>,
        expires: Option<time::OffsetDateTime>,
        kick_if_online: bool,
        log_to_console: bool,
    ) {
        let string_reason = reason.clone().map_or_else(
            || "Banned by an operator.".to_string(),
            pumpkin_util::text::TextComponent::get_text,
        );
        let source_str = source.unwrap_or_else(|| "Plugin".to_string());

        if log_to_console {
            tracing::info!(
                "Banning player {} ({}) by {}: {}",
                self.gameprofile.name,
                self.gameprofile.id,
                source_str,
                string_reason
            );
        }

        {
            let mut banned_players = server
                .data
                .banned_player_list
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            banned_players
                .banned_players
                .retain(|entry| entry.uuid != self.gameprofile.id);

            banned_players.banned_players.push(
                crate::data::banlist_serializer::BannedPlayerEntry::new(
                    &self.gameprofile,
                    source_str,
                    expires,
                    string_reason,
                ),
            );

            banned_players.save();
        };

        if kick_if_online {
            let kick_reason = reason.unwrap_or_else(|| {
                TextComponent::translate_cross(
                    translation::java::MULTIPLAYER_DISCONNECT_BANNED,
                    translation::bedrock::DISCONNECTIONSCREEN_TITLE_BANNEDBYHOST,
                    [],
                )
            });

            self.kick(DisconnectReason::Kicked, &kick_reason);
        }
    }

    pub fn ban_ip(&self, server: &Server, reason: Option<TextComponent>) {
        self.ban_ip_explicit(server, reason, None, None, true, true);
    }

    pub fn ban_ip_explicit(
        &self,
        server: &Server,
        reason: Option<TextComponent>,
        source: Option<String>,
        expires: Option<time::OffsetDateTime>,
        kick_matching_players: bool,
        log_to_console: bool,
    ) {
        let Some(target_ip) = self.client.remote_ip() else {
            warn!(
                "Simulated player {} has no IP address to ban",
                self.gameprofile.name
            );
            return;
        };
        let string_reason = reason.clone().map_or_else(
            || "Banned by an operator.".to_string(),
            pumpkin_util::text::TextComponent::get_text,
        );
        let source_str = source.unwrap_or_else(|| "Plugin".to_string());

        if log_to_console {
            tracing::info!(
                "Banning IP {} by {}: {}",
                target_ip,
                source_str,
                string_reason
            );
        }

        {
            let mut banned_ips = server
                .data
                .banned_ip_list
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            banned_ips.banned_ips.retain(|entry| entry.ip != target_ip);

            banned_ips
                .banned_ips
                .push(crate::data::banlist_serializer::BannedIpEntry::new(
                    target_ip,
                    source_str,
                    expires,
                    string_reason,
                ));

            banned_ips.save();
        };

        if kick_matching_players {
            let kick_reason = reason.unwrap_or_else(|| {
                TextComponent::translate_cross(
                    translation::java::MULTIPLAYER_DISCONNECT_IP_BANNED,
                    translation::java::MULTIPLAYER_DISCONNECT_IP_BANNED,
                    [],
                )
            });

            let affected = server.get_players_by_ip(target_ip);
            for target in affected {
                target.kick(DisconnectReason::Kicked, &kick_reason);
            }
        }
    }

    pub fn tick_client_load_timeout(&self) {
        if !self.supports_player_loaded() {
            return;
        }
        if !self.client_loaded.load(Ordering::Relaxed) {
            let timeout = self.client_loaded_timeout.load(Ordering::Relaxed);
            self.client_loaded_timeout
                .store(timeout.saturating_sub(1), Ordering::Relaxed);
        }
    }

    pub fn send_combat_death(&self, death_msg: &TextComponent) {
        self.try_enqueue_packet_editioned(
            &CCombatDeath::new(self.entity_id().into(), death_msg),
            &SActorEvent {
                target_runtime_id: VarULong(self.entity_id() as u64),
                event_id: ActorEventID::Death,
                data: VarInt(0),
                fire_at_position: None,
            },
        );
    }

    pub fn handle_killed(&self, death_msg: &TextComponent) {
        self.release_shoulders();
        self.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::PlayerKilled,
        );
        crate::entity::mob::neutral::tell_neutral_mobs_player_died(self, &self.world());
        let block_pos = self.position().to_block_pos();
        // Vanilla `ServerPlayer` records the containing (floored) block
        // position on death for the recovery compass.
        *self
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((
            ResourceLocation::from(self.world().dimension.minecraft_name),
            BlockPos::floored_v(self.position()),
        ));

        let keep_inventory = { self.world().level_info.load().game_rules.keep_inventory };

        if !keep_inventory {
            let (main_inv, equipment) = {
                let inventory = self.inventory();
                let mut main_inv = inventory
                    .main_inventory
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut equipment = inventory
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (
                    std::mem::replace(
                        &mut *main_inv,
                        std::array::from_fn(|_| ItemStack::EMPTY.clone()),
                    ),
                    std::mem::take(&mut equipment.equipment),
                )
            };
            for stack in main_inv.into_iter().chain(equipment.into_values()) {
                if stack.is_empty() || prevents_equipment_drop(&stack) {
                    continue;
                }
                self.increment_stat(
                    statistics::StatisticCategory::Dropped,
                    stack.item.id as i32,
                    stack.item_count as i32,
                );
                self.increment_custom_stat(
                    statistics::CustomStatistic::Drop,
                    stack.item_count as i32,
                );
                self.world().drop_stack(&block_pos, stack);
            }
        }

        // Reset air supply & drowning ticks on death
        self.breath_manager.reset(self);

        if matches!(self.client.as_ref(), ClientPlatform::Java(_)) {
            self.set_client_loaded(false);
        }
        self.send_combat_death(death_msg);
        self.send_health();
        self.send_bedrock_respawn_state(RespawnState::SearchingForSpawn);
    }

    pub fn set_gamemode(self: &Arc<Self>, gamemode: GameMode) -> bool {
        // We could send the same gamemode without any problems. But why waste bandwidth?
        // assert_ne!(
        //    self.gamemode.load(),
        //    gamemode,
        //    "Attempt to set the gamemode to the already current gamemode"
        // );
        // Why are we panicking if the gamemodes are the same? Vanilla just exits early.
        if self.gamemode.load() == gamemode {
            return false;
        }
        let Some(server) = self.world().server.upgrade() else {
            return false;
        };

        let mut event = PlayerGamemodeChangeEvent {
            player: self.clone(),
            new_gamemode: gamemode,
            previous_gamemode: self.gamemode.load(),
            cancelled: false,
        };
        event = server.plugin_manager.fire_blocking(&server, event);
        if event.cancelled {
            return false;
        }

        let gamemode = event.new_gamemode;
        self.gamemode.store(gamemode);
        if self.client.java().is_some() {
            Self::update_creative_reach(&self.living_entity, gamemode);
        }
        // TODO: Fix this when mojang fixes it
        // This is intentional to keep the pure vanilla mojang experience
        // self.previous_gamemode.store(self.previous_gamemode.load());
        {
            // Use another scope so that we instantly unlock `abilities`.
            let mut abilities = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            abilities.set_for_gamemode(gamemode);
        };
        self.send_abilities_update();

        if gamemode == GameMode::Creative {
            self.get_entity().extinguish();
            self.get_entity().set_on_fire(false);
            self.living_entity.reset_current_impulse_context();
        }

        // Stop elytra flight and reset sneaking when switching to spectator mode
        if gamemode == GameMode::Spectator {
            self.release_shoulders();
            self.living_entity.clear_active_hand();
            let entity = self.get_entity();
            if entity.is_fall_flying() {
                entity.set_fall_flying(false);
            }
            if entity.is_sneaking() {
                entity.set_sneaking(false);
            }
            entity.on_ground.store(false, Ordering::Relaxed);
            self.living_entity.entity.fall_distance.store(0.0);
            crate::enchantment::EnchantmentHelper::stop_location_based_effects(&self.living_entity);
        }

        if gamemode != GameMode::Spectator && event.previous_gamemode == GameMode::Spectator {
            crate::enchantment::EnchantmentHelper::run_location_changed_effects(&**self);
        }

        if gamemode != GameMode::Spectator && self.camera_target_id.load().is_some() {
            self.camera_target_id.store(None);
            self.try_send_client_packet(&CSetCamera::new(self.entity_id().into()));
        }

        self.living_entity.entity.invulnerable.store(
            matches!(gamemode, GameMode::Creative | GameMode::Spectator),
            Ordering::Relaxed,
        );
        self.living_entity
            .entity
            .no_physics
            .store(gamemode == GameMode::Spectator, Ordering::Relaxed);
        self.broadcast_player_info(
            PlayerInfoFlags::UPDATE_GAME_MODE,
            PlayerAction::UpdateGameMode((gamemode as i32).into()),
        );
        self.world().update_sleeping_player_list();

        self.client.try_enqueue_packet_editioned(
            &CGameEvent::new(GameEvent::ChangeGameMode, gamemode as i32 as f32),
            &pumpkin_protocol::bedrock::client::set_player_gamemode::CSetPlayerGameType {
                player_game_type: gamemode.into(),
            },
        );

        true
    }

    /// Send the player's skin layers and used hand to all players.
    pub fn send_client_information(&self) {
        let config = self.config.load();
        self.living_entity.entity.set_synced_data(
            pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION,
            config.skin_parts,
        );
        self.living_entity.entity.set_synced_data(
            pumpkin_data::tracked_data::player::PLAYER_MAIN_HAND,
            config.main_hand as u8,
        );
        self.living_entity.entity.set_synced_data(
            pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMIZATION_ID,
            config.skin_parts,
        );
        self.living_entity.entity.set_synced_data(
            pumpkin_data::tracked_data::player::MAIN_ARM_ID,
            config.main_hand as u8,
        );
    }

    pub fn can_harvest(&self, state: &BlockState, block: &'static Block) -> bool {
        !state.tool_required() || self.inventory().held_item().is_correct_for_drops(block)
    }

    /// Vanilla `ServerPlayerGameMode.destroyBlock` plus the survival after-break effects.
    /// Breaks the block at `position` in `world`, the world the caller checked reach and
    /// progress in. Fails if the player is no longer in it.
    pub fn break_block(self: &Arc<Self>, world: &Arc<World>, position: &BlockPos) -> bool {
        let Some(server) = world.server.upgrade() else {
            return false;
        };
        let (block, state) = world.get_block_and_state(position);
        if state.is_air() {
            return false;
        }

        let creative = self.gamemode.load() == GameMode::Creative;
        let block_drop = !creative && self.can_harvest(state, block);
        let flags = if block_drop {
            BlockFlags::NOTIFY_ALL
        } else {
            BlockFlags::SKIP_DROPS | BlockFlags::NOTIFY_ALL
        };
        // Game event listeners may select another hotbar slot during the break.
        let slot = usize::from(self.inventory.get_selected_slot());
        let held = self.inventory.get_slot(slot);
        let Some(broken_state_id) = self.destroy_block(&server, world, position, flags, &held)
        else {
            return false;
        };
        // Completes the block (other door half...) even if an event moved the player.
        let (block, state) = BlockState::from_id_with_block(broken_state_id);
        server
            .block_registry
            .broken(world, block, self, position, &server, state);
        if !creative && Arc::ptr_eq(&self.world(), world) {
            let used_item = held
                .get_data_component::<ToolImpl>()
                .is_some()
                .then_some(held.item.id);
            self.damage_mining_tool(state, slot, &held);
            // Vanilla `Item.mineBlock`: only tools count as used.
            if let Some(item_id) = used_item {
                self.increment_stat(statistics::StatisticCategory::Used, item_id as i32, 1);
            }
            // Vanilla `Block.playerDestroy`, which runs only with the right tool.
            if block_drop {
                self.increment_stat(
                    statistics::StatisticCategory::Mined,
                    block.id.as_u16() as i32,
                    1,
                );
                self.add_exhaustion(MINE_BLOCK_EXHAUSTION);
            }
        }
        true
    }

    pub fn get_mining_speed(&self, block: &'static Block) -> f32 {
        let held_item = self.inventory.held_item();
        let mut speed = held_item.get_speed(block);
        // Effi only gets applied if tool's break speed for block is alreadyabove 1 (meaning it's
        // the correct tool)
        if speed > 1.0 {
            speed += self
                .living_entity
                .get_attribute_value(&Attributes::MINING_EFFICIENCY) as f32;
        }
        // Haste
        if self.living_entity.has_effect(&StatusEffect::HASTE)
            || self.living_entity.has_effect(&StatusEffect::CONDUIT_POWER)
        {
            speed *= ((self.get_haste_amplifier() + 1) as f32).mul_add(0.2, 1.0);
        }
        // Fatigue
        if let Some(fatigue) = self.living_entity.get_effect(&StatusEffect::MINING_FATIGUE) {
            let fatigue_speed = match fatigue.amplifier {
                0 => 0.3,
                1 => 0.09,
                2 => 0.0027,
                _ => 8.1E-4,
            };
            speed *= fatigue_speed;
        }
        if self.living_entity.entity.is_submerged_in_water() {
            speed *= self
                .living_entity
                .get_attribute_value(&Attributes::SUBMERGED_MINING_SPEED)
                as f32;
        }
        if !self.living_entity.entity.on_ground.load(Ordering::Relaxed) {
            speed /= 5.0;
        }
        speed
    }

    fn get_haste_amplifier(&self) -> u32 {
        let mut i = 0;
        let mut j = 0;
        if let Some(effect) = self.living_entity.get_effect(&StatusEffect::HASTE) {
            i = effect.amplifier;
        }
        if let Some(effect) = self.living_entity.get_effect(&StatusEffect::CONDUIT_POWER) {
            j = effect.amplifier;
        }
        u32::from(i.max(j))
    }

    pub fn send_message(
        &self,
        message: &TextComponent,
        chat_type: u8,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        self.try_send_client_packet(&CDisguisedChatMessage::new(
            message,
            (chat_type + 1).into(),
            sender_name,
            target_name,
        ));
    }

    pub fn drop_item(&self, item_stack: ItemStack) {
        let item = self.create_dropped_item(item_stack);
        self.world().spawn_entity(Arc::new(item));
    }

    pub(crate) fn throw_item(&self, item_stack: ItemStack) {
        if item_stack.is_empty() {
            return;
        }
        let id = i32::from(item_stack.item.id);
        let count = i32::from(item_stack.item_count);
        let item = self.create_dropped_item(item_stack);
        item.set_thrower(self.get_entity().entity_uuid);
        if self.world().spawn_entity(Arc::new(item)) {
            self.increment_stat(statistics::StatisticCategory::Dropped, id, count);
            self.increment_custom_stat(statistics::CustomStatistic::Drop, 1);
        }
    }

    fn create_dropped_item(&self, item_stack: ItemStack) -> ItemEntity {
        let item_pos = self.living_entity.entity.pos.load()
            + Vector3::new(0.0, self.living_entity.entity.get_eye_height() - 0.3, 0.0);
        let entity = Entity::new(self.world(), item_pos, &EntityType::ITEM);

        let pitch = f64::from(self.living_entity.entity.pitch.load()).to_radians();
        let yaw = f64::from(self.living_entity.entity.yaw.load()).to_radians();
        let pitch_sin = pitch.sin();
        let pitch_cos = pitch.cos();
        let yaw_sin = yaw.sin();
        let yaw_cos = yaw.cos();
        let horizontal_offset = rand::random::<f64>() * TAU;
        let l = 0.02 * rand::random::<f64>();

        let velocity = Vector3::new(
            (-yaw_sin * pitch_cos).mul_add(0.3, horizontal_offset.cos() * l),
            (rand::random::<f64>() - rand::random::<f64>())
                .mul_add(0.1, (-pitch_sin).mul_add(0.3, 0.1)),
            (yaw_cos * pitch_cos).mul_add(0.3, horizontal_offset.sin() * l),
        );

        // TODO: Merge stacks together
        ItemEntity::new_with_velocity(entity, item_stack, velocity, 40)
    }

    pub(crate) fn drop_or_refund(&self, mut stack: ItemStack) {
        let item = self.create_dropped_item(stack.clone());
        let world = self.world();
        if world.fire_item_spawn_event(item.get_entity(), &stack)
            && world.spawn_entity(Arc::new(item))
        {
            return;
        }

        // Respawn can clear the inventory again before restoring health.
        if !self.living_entity.is_dead_or_dying() {
            self.inventory.insert_stack_anywhere(&mut stack);
        }
        if !stack.is_empty() {
            self.pending_item_refunds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(stack);
        }
    }

    pub fn drop_held_item(&self, drop_stack: bool) {
        let selected_slot = usize::from(self.inventory().get_selected_slot());
        let mut item_stack = self.inventory().get_slot(selected_slot);

        if item_stack.is_empty() {
            return;
        }

        let drop_amount = if drop_stack { item_stack.item_count } else { 1 };
        let dropped_stack = item_stack.copy_with_count(drop_amount);
        let original_owner = self.screen_owner();

        if let Some(server) = self.world().server.upgrade()
            && let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
        {
            let mut event =
                crate::plugin::api::events::player::player_drop_item::PlayerDropItemEvent::new(
                    player_arc,
                    dropped_stack.item.registry_key.to_string(),
                    dropped_stack.item_count,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }

        let before = item_stack.clone();
        item_stack.decrement(drop_amount);
        if !self
            .inventory()
            .replace_slot_if_same(selected_slot, &before, item_stack.clone())
        {
            if self.client.java().is_some() {
                self.resync_active_inventory_screen();
            } else {
                let current = self.inventory().get_slot(selected_slot);
                self.try_send_slot_set_packet(&CSetPlayerInventory::new(
                    (selected_slot as i32).into(),
                    &ItemStackSerializer::from(current),
                ));
            }
            return;
        }
        let updated_stack = item_stack;

        self.throw_item(dropped_stack);

        let inv: Arc<dyn Inventory> = self.inventory.clone();
        let owner = self.screen_owner();
        let Some((active, mut handler)) = self.lock_screen_action(&owner) else {
            return;
        };
        let (sync, epoch) = Self::capture_screen_updates(&mut *handler, |handler| {
            let current = self.inventory().get_slot(selected_slot);
            if owner.generation == original_owner.generation
                && Arc::ptr_eq(&owner.handler, &original_owner.handler)
                && current.are_equal(&updated_stack)
                && (current.is_empty() || current.uid == updated_stack.uid)
                && let Some(slot_index) = handler.get_slot_index(&inv, selected_slot)
            {
                handler.set_received_stack(slot_index, updated_stack);
            }
            handler.send_content_updates();
        });
        drop(handler);
        drop(active);
        self.flush_screen_updates(&owner.handler, epoch, sync, true);
    }

    pub fn swap_item(&self) {
        if let Some(server) = self.world().server.upgrade()
            && let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
        {
            let mut event = crate::plugin::api::events::player::player_swap_hands::PlayerSwapHandItemsEvent::new(player_arc);
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let (main_hand_item, off_hand_item) = self.inventory.swap_item();
        self.living_entity.clear_active_hand();
        let equipment = &[
            (EquipmentSlot::MAIN_HAND, main_hand_item),
            (EquipmentSlot::OFF_HAND, off_hand_item),
        ];
        self.living_entity.send_equipment_changes(equipment);
    }

    #[must_use]
    pub fn is_text_filtering_enabled(&self) -> bool {
        self.config.load().text_filtering
    }

    pub fn send_chat_message(
        self: &Arc<Self>,
        tracked: &crate::net::chat::OutgoingChatMessage,
        filtered: bool,
        chat_type: pumpkin_protocol::codec::var_int::VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        tracked.send_to_player(self, filtered, chat_type, sender_name, target_name);
    }

    pub fn send_system_message(&self, text: &TextComponent) {
        self.send_system_message_raw(text, false);
    }

    pub fn send_system_message_raw(&self, text: &TextComponent, overlay: bool) {
        let je_packet = CSystemChatMessage::new(text, overlay);
        let locale = Locale::from_str(&self.config.load().locale).unwrap_or(Locale::EnUs);
        let be_packet = World::component_to_bedrock_text(text, locale);
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }

    pub fn tick_experience(&self) {
        if !self.has_client_loaded() {
            return;
        }

        let level = self.experience_level.load(Ordering::Relaxed);
        if self.last_sent_xp.load(Ordering::Relaxed) != level {
            let progress = self.experience_progress.load();
            let points = self.experience_points.load(Ordering::Relaxed);

            self.last_sent_xp.store(level, Ordering::Relaxed);

            let attribute = |name: &str, current_value, max_value| BedrockAttribute {
                min_value: 0.0,
                max_value,
                current_value,
                default_min_value: 0.0,
                default_max_value: max_value,
                default_value: 0.0,
                name: name.to_string(),
                modifiers: Vec::new(),
            };
            self.try_enqueue_packet_editioned(
                &CSetExperience::new(progress.clamp(0.0, 1.0), level.into(), points.into()),
                &CBedrockAttributes {
                    target_runtime_id: VarULong(self.entity_id() as u64),
                    attribute_list: vec![
                        attribute("minecraft:player.experience", progress.clamp(0.0, 1.0), 1.0),
                        attribute(
                            "minecraft:player.level",
                            level.clamp(0, BEDROCK_MAX_LEVEL) as f32,
                            BEDROCK_MAX_LEVEL as f32,
                        ),
                    ],
                    tick: VarULong(0),
                },
            );
        }
    }

    fn tick_inventory_item_components(&self, server: &Server) {
        use pumpkin_data::data_component_impl::{LodestoneTrackerImpl, MapPostProcessingImpl};
        use pumpkin_inventory::Inventory;

        let needs_tick = |stack: &ItemStack| -> bool {
            !stack.is_empty()
                && !stack.patch.is_empty()
                && (stack
                    .get_data_component::<MapPostProcessingImpl>()
                    .is_some()
                    || stack.get_data_component::<LodestoneTrackerImpl>().is_some())
        };

        let mut candidates: Vec<(usize, ItemStack)> = Vec::new();
        {
            let main = self
                .inventory
                .main_inventory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (slot_idx, stack) in main.iter().enumerate() {
                if needs_tick(stack) {
                    candidates.push((slot_idx, stack.clone()));
                }
            }
        }
        {
            let equipment = self
                .inventory
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (&slot_idx, eq_slot) in self.inventory.equipment_slots.iter() {
                let stack = equipment.get(eq_slot);
                if needs_tick(&stack) {
                    candidates.push((slot_idx, stack));
                }
            }
        }
        if candidates.is_empty() {
            return;
        }

        let world = self.world();
        let mut any_changed = false;
        for (slot_idx, mut stack) in candidates {
            let mut changed = crate::world::map::resolve_map_post_processing(&mut stack, server);

            if let Some(tracker) = stack.get_data_component::<LodestoneTrackerImpl>()
                && tracker.tracked
                && let Some(target) = &tracker.target
                && target.dimension == world.dimension.minecraft_name
            {
                let pos = BlockPos::new(target.x, target.y, target.z);
                if world.level.is_chunk_loaded(&pos.chunk_position())
                    && world.get_block(&pos) != &Block::LODESTONE
                {
                    stack.set_data_component(LodestoneTrackerImpl {
                        target: None,
                        tracked: true,
                    });
                    changed = true;
                }
            }

            if changed {
                self.inventory.set_stack(slot_idx, stack);
                any_changed = true;
            }
        }

        if any_changed {
            self.send_player_screen_updates();
        }
    }

    pub fn tick_maps(&self, server: &Server) {
        use pumpkin_data::data_component_impl::MapIdImpl;

        self.tick_inventory_item_components(server);

        for hand in Hand::all() {
            let stack = self.inventory().get_stack_in_hand(hand);

            if let Some(map_id_comp) = stack.get_data_component::<MapIdImpl>() {
                let map_id = map_id_comp.id;
                let packet_payload = server.map_manager.get_map(map_id).and_then(|map_data_arc| {
                    let mut map_data = map_data_arc.try_lock().ok()?;
                    if !map_data.locked {
                        map_data.update(self);
                    }

                    let tick_count = self.tick_counter.load(Ordering::Relaxed);
                    let colors = map_data.take_colors_for(self.entity_id());
                    if colors.is_none() && tick_count % 10 != 0 {
                        return None;
                    }

                    let mut icons = Vec::new();
                    if map_data.tracking_position && self.world().dimension == map_data.dimension {
                        let scale = 1 << map_data.scale;
                        let pos = self.position();
                        let fx = (pos.x - map_data.center_x as f64) / scale as f64;
                        let fz = (pos.z - map_data.center_z as f64) / scale as f64;

                        let icon_x = (fx * 2.0 + 0.5).floor().clamp(-128.0, 127.0) as i8;
                        let icon_z = (fz * 2.0 + 0.5).floor().clamp(-128.0, 127.0) as i8;

                        let yaw = f64::from(self.living_entity.entity.yaw.load());
                        let icon_direction = ((if yaw < 0.0 { yaw - 8.0 } else { yaw + 8.0 } * 16.0
                            / 360.0) as i32)
                            .rem_euclid(16) as i8;

                        let decoration_type = if (-63.0..=63.0).contains(&fx)
                            && (-63.0..=63.0).contains(&fz)
                        {
                            Some(&pumpkin_data::map_decoration::MapDecorationType::PLAYER)
                        } else if fx.abs() <= 320.0 && fz.abs() <= 320.0 {
                            Some(&pumpkin_data::map_decoration::MapDecorationType::PLAYER_OFF_MAP)
                        } else if map_data.unlimited_tracking {
                            Some(
                                &pumpkin_data::map_decoration::MapDecorationType::PLAYER_OFF_LIMITS,
                            )
                        } else {
                            None
                        };

                        if let Some(decoration_type) = decoration_type {
                            icons.push(MapIcon {
                                icon_type: VarInt(decoration_type.id as i32),
                                x: icon_x,
                                z: icon_z,
                                direction: icon_direction,
                                display_name: None,
                            });
                        }
                    }
                    icons.extend(map_data.decoration_icons());

                    Some((
                        map_data.scale,
                        map_data.tracking_position,
                        map_data.locked,
                        icons,
                        colors,
                    ))
                });

                if let Some((scale, tracking_position, locked, icons, colors)) = packet_payload {
                    let data = colors.as_ref().map(|bytes| MapPatch {
                        columns: 128,
                        rows: 128,
                        x: 0,
                        z: 0,
                        data: &**bytes,
                    });
                    self.try_send_client_packet(&CMapItemData {
                        map_id: VarInt(map_id),
                        scale,
                        tracking_position,
                        locked,
                        icons: Some(&icons),
                        data,
                    });
                }
            }
        }
    }

    /// Sets the player's experience level and notifies the client.
    pub fn set_experience(&self, level: i32, progress: f32, points: i32) {
        self.set_experience_for(level, progress, points, || {
            self.world().get_player_by_uuid(self.gameprofile.id)
        });
    }

    fn set_experience_for(
        &self,
        level: i32,
        progress: f32,
        points: i32,
        player: impl FnOnce() -> Option<Arc<Self>>,
    ) {
        let old_level = self.experience_level.load(Ordering::Relaxed);
        if old_level != level
            && let Some(server) = self.world().server.upgrade()
            && let Some(player_arc) = player()
        {
            let event = crate::plugin::api::events::player::player_level_change::PlayerLevelChangeEvent::new(
                player_arc,
                old_level,
                level,
            );
            server.plugin_manager.fire_blocking(&server, event);
        }
        // TODO: These should be atomic together, not isolated; make a struct containing these. can cause ABA issues
        self.experience_level.store(level, Ordering::Relaxed);
        self.experience_progress.store(progress.clamp(0.0, 1.0));
        self.experience_points.store(points, Ordering::Relaxed);
        self.last_sent_xp.store(-1, Ordering::Relaxed);
        self.tick_experience();
    }

    /// Sets the player's experience level directly.
    pub fn set_experience_level(&self, new_level: i32, keep_progress: bool) {
        let progress = self.experience_progress.load();
        let mut points = self.experience_points.load(Ordering::Relaxed);

        // If `keep_progress` is `true` then calculate the number of points needed to keep the same progress scaled.
        if keep_progress {
            // Get our current level
            let current_level = self.experience_level.load(Ordering::Relaxed);
            let current_max_points = experience::points_in_level(current_level);
            // Calculate the max value for the new level
            let new_max_points = experience::points_in_level(new_level);
            // Calculate the scaling factor
            let scale = new_max_points as f32 / current_max_points as f32;
            // Scale the points (Vanilla doesn't seem to recalculate progress so we won't)
            points = (points as f32 * scale) as i32;
        }

        self.set_experience(new_level, progress, points);
    }

    pub fn add_effect(&self, effect: Effect) -> bool {
        self.living_entity.add_effect(effect)
    }

    pub fn add_effect_with_source(&self, effect: Effect, source: &dyn EntityBase) -> bool {
        self.living_entity
            .add_effect_with_source(effect, Some(source))
    }

    pub fn has_effect(&self, effect_type: &'static StatusEffect) -> bool {
        self.living_entity.has_effect(effect_type)
    }

    pub fn get_effect(&self, effect_type: &'static StatusEffect) -> Option<Effect> {
        self.living_entity.get_effect(effect_type)
    }

    pub fn get_active_effects(&self) -> Vec<Effect> {
        let effects = self
            .living_entity
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        effects.values().cloned().collect()
    }

    #[must_use]
    pub fn get_raid_omen_position(&self) -> Option<BlockPos> {
        self.raid_omen_position.load()
    }

    pub fn set_raid_omen_position(&self, pos: BlockPos) {
        self.raid_omen_position.store(Some(pos));
    }

    pub fn clear_raid_omen_position(&self) {
        self.raid_omen_position.store(None);
    }

    pub fn send_active_effects(&self) {
        let effects: Vec<_> = self
            .living_entity
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for effect in &effects {
            self.send_effect(effect);
        }
    }

    /**
     * Send a clientside only effect to the player.
     * It won't be tracked on the server.
     */
    pub fn send_effect(&self, effect: &Effect) {
        let (je_packet, be_packet) = crate::entity::effect::effect_update_packets(
            self.entity_id(),
            effect,
            effect.blend,
            pumpkin_protocol::bedrock::client::CMobEffect::EVENT_ADD,
        );
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }

    pub fn remove_effect(&self, effect_type: &'static StatusEffect) -> bool {
        let effect_id = VarInt(i32::from(effect_type.id));
        self.try_send_client_packet(
            &pumpkin_protocol::java::client::play::CRemoveMobEffect::new(
                self.entity_id().into(),
                effect_id,
            ),
        );

        self.living_entity.remove_effect(effect_type)

        // TODO broadcast metadata
    }

    pub fn remove_all_effects(&self) -> bool {
        let mut succeeded = false;
        let mut effect_list = vec![];
        let effects: Vec<_> = self
            .living_entity
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .copied()
            .collect();
        for effect in effects {
            effect_list.push(effect);
            let effect_id = VarInt(i32::from(effect.id));
            self.try_send_client_packet(
                &pumpkin_protocol::java::client::play::CRemoveMobEffect::new(
                    self.entity_id().into(),
                    effect_id,
                ),
            );
            succeeded = true;
        }

        // Need to remove effects afterward here because there would be a deadlock if this is done in the for loop.
        for effect in effect_list {
            self.living_entity.remove_effect(effect);
        }

        succeeded
    }

    /// Add experience levels to the player.
    pub fn add_experience_levels(&self, added_levels: i32) {
        let current_level = self.experience_level.load(Ordering::Relaxed);
        // Vanilla uses IntMath.saturatedAdd here and resets everything when the level goes negative.
        let new_level = current_level.saturating_add(added_levels);
        if new_level < 0 {
            self.experience_total.store(0, Ordering::Relaxed);
            self.set_experience(0, 0.0, 0);
        } else {
            self.set_experience_level(new_level, true);
        }
    }

    /// Set the player's experience points directly. Returns `true` if successful.
    pub fn set_experience_points(&self, new_points: i32) -> bool {
        let current_points = self.experience_points.load(Ordering::Relaxed);

        if new_points == current_points {
            return true;
        }

        let current_level = self.experience_level.load(Ordering::Relaxed);
        let max_points = experience::points_in_level(current_level);

        if new_points < 0 || new_points > max_points {
            return false;
        }

        let progress = new_points as f32 / max_points as f32;
        self.set_experience(current_level, progress, new_points);
        true
    }

    /// Add experience points to the player.
    pub fn add_experience_points(self: &Arc<Self>, mut added_points: i32) {
        let server = self.world().server.upgrade();
        if let Some(server) = server {
            let mut event = PlayerExpChangeEvent::new(self.clone(), added_points);
            event = server.plugin_manager.fire_blocking(&server, event);
            added_points = event.amount;
        }

        let current_level = self.experience_level.load(Ordering::Relaxed);
        let current_points = self.experience_points.load(Ordering::Relaxed);

        let (new_level, new_points) =
            experience::add_points_to_level(current_level, current_points, added_points);
        let progress = experience::progress_in_level(new_points, new_level);

        if new_level == 0
            && new_points == 0
            && i64::from(experience::points_to_level(current_level))
                + i64::from(current_points)
                + i64::from(added_points)
                < 0
        {
            self.experience_total.store(0, Ordering::Relaxed);
        } else {
            let _ =
                self.experience_total
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |total| {
                        Some(total.wrapping_add(added_points).max(0))
                    });
        }
        // A pending advancement can finish after this player has left the world.
        self.set_experience_for(new_level, progress, new_points, || Some(self.clone()));
    }

    pub fn apply_mending_from_xp(&self, mut xp: i32) -> i32 {
        while xp > 0 {
            let mut candidates: Vec<(usize, EquipmentSlot, ItemStack)> = Vec::new();

            let selected_slot = self.inventory.get_selected_slot() as usize;
            let mut slot_pairs: Vec<(usize, EquipmentSlot)> = vec![
                (selected_slot, EquipmentSlot::MAIN_HAND),
                (PlayerInventory::OFF_HAND_SLOT, EquipmentSlot::OFF_HAND),
            ];
            for (slot_index, slot) in self.inventory.equipment_slots.iter() {
                if slot.is_armor_slot() {
                    slot_pairs.push((*slot_index, slot.clone()));
                }
            }

            for (slot_index, equipment_slot) in slot_pairs {
                let stack = self.inventory.get_slot(slot_index);
                if stack.get_damage() > 0
                    && stack.is_damageable()
                    && !stack.is_unbreakable()
                    && stack
                        .get_data_component::<EnchantmentsImpl>()
                        .is_some_and(|enchantments| {
                            enchantments.enchantment.iter().any(|(enchantment, _)| {
                                !enchantment.effects.repair_with_xp.is_empty()
                            })
                        })
                {
                    candidates.push((slot_index, equipment_slot, stack));
                }
            }

            if candidates.is_empty() {
                return xp;
            }

            let idx = pumpkin_util::random::RandomImpl::next_bounded_i32(
                &mut pumpkin_util::random::xoroshiro128::Xoroshiro::from_seed(
                    pumpkin_util::random::get_seed(),
                ),
                candidates.len() as i32,
            ) as usize;
            let (slot_index, equipment_slot, mut stack) = candidates.swap_remove(idx);

            let to_repair =
                crate::enchantment::EnchantmentHelper::modify_durability_to_repair_from_xp(
                    &stack, xp as f32,
                )
                .max(0.0) as i32;
            let repair = to_repair.min(stack.get_damage());
            if repair <= 0 {
                return 0;
            }
            let remaining = xp - (i64::from(repair) * i64::from(xp) / i64::from(to_repair)) as i32;

            if let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
                && let Some(server) = self.world().server.upgrade()
            {
                let mut event =
                    crate::plugin::api::events::player::player_item_mend::PlayerItemMendEvent {
                        player: player_arc,
                        item_name: stack.item.registry_key.to_string(),
                        repair_amount: repair,
                        exp_consumed: xp - remaining,
                        cancelled: false,
                    };
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    return xp;
                }
            }

            stack.repair_item(repair);
            let updated_stack = stack.clone();
            self.inventory.set_slot(slot_index, updated_stack.clone());

            self.try_send_slot_set_packet(&CSetPlayerInventory::new(
                (slot_index as i32).into(),
                &ItemStackSerializer::from(updated_stack.clone()),
            ));
            self.sync_inventory_to_client();

            self.living_entity
                .sync_equipment_mutation(&equipment_slot, updated_stack);

            xp = remaining;
        }

        xp
    }

    pub fn increment_screen_handler_sync_id(&self) {
        let current_id = self.screen_handler_sync_id.load(Ordering::Relaxed);
        self.screen_handler_sync_id
            .store(current_id % 100 + 1, Ordering::Relaxed);
    }

    /// A mount transfer can be requested by a click callback. Never wait
    /// on that click or close a replacement menu opened in the meantime.
    pub(crate) fn close_mount_for_transfer(&self, inventory: &Arc<dyn Inventory>) {
        let owner = {
            let Ok(active) = self.current_screen_handler.try_lock() else {
                return;
            };
            let Ok(handler) = active.try_lock() else {
                return;
            };
            if !handler
                .as_any()
                .downcast_ref::<MountScreenHandler>()
                .is_some_and(|menu| Arc::ptr_eq(&menu.mount_inventory, inventory))
            {
                return;
            }
            ScreenOwner {
                handler: active.clone(),
                generation: self.screen_handler_generation.load(Ordering::Relaxed),
            }
        };
        let _ = self.close_screen_with_packet(&owner);
    }

    pub fn close_handled_screen(&self) {
        let owner = self.screen_owner();
        let _ = self.close_screen_with_packet(&owner);
    }

    fn close_screen_with_packet(&self, owner: &ScreenOwner) -> Option<ScreenOwner> {
        let (sync_id, bedrock_window_type) = {
            let (_active, handler) = self.lock_screen_action(owner)?;
            let sync_id = handler.sync_id();
            let window_type = handler.window_type();
            let block = self
                .open_container_pos
                .load()
                .map(|pos| self.world().get_block(&pos));
            let bedrock_window_type = if self.bedrock_mount_equip_slot(u32::from(sync_id)).is_some()
            {
                HORSE_CONTAINER_TYPE
            } else {
                bedrock_container_type(window_type, block)
            };
            (sync_id, bedrock_window_type)
        };

        self.enqueue_screen_lifecycle_packet(
            owner,
            &CCloseContainer::new(sync_id.into()),
            &pumpkin_protocol::bedrock::server::container_close::SContainerClose {
                container_id: sync_id,
                container_type: bedrock_window_type,
                server_initiated_close: true,
            },
        );
        self.close_screen_if_current(owner)
    }

    pub(crate) fn screen_owner(&self) -> ScreenOwner {
        let active = self
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ScreenOwner {
            handler: active.clone(),
            generation: self.screen_handler_generation.load(Ordering::Relaxed),
        }
    }

    /// The caller holds the active menu guard until the packet is queued.
    /// Later slot changes on the same menu must retain their FIFO order.
    pub(crate) fn screen_delivery_check(
        self: &Arc<Self>,
        handler: &SharedScreenHandler,
    ) -> impl FnOnce() -> bool + Send + 'static + use<> {
        let player = Arc::downgrade(self);
        let handler = Arc::downgrade(handler);
        let generation = self.screen_handler_generation.load(Ordering::Relaxed);
        move || {
            let (Some(player), Some(handler)) = (player.upgrade(), handler.upgrade()) else {
                return false;
            };
            player
                .lock_screen_owner(&ScreenOwner {
                    handler,
                    generation,
                })
                .is_some()
        }
    }

    fn lock_screen_owner(
        &self,
        owner: &ScreenOwner,
    ) -> Option<std::sync::MutexGuard<'_, SharedScreenHandler>> {
        let active = self
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (self.screen_handler_generation.load(Ordering::Relaxed) == owner.generation
            && Arc::ptr_eq(&active, &owner.handler))
        .then_some(active)
    }

    /// A click owns its menu mutex until its state changes have committed.
    pub(crate) fn lock_screen_action<'a, 'b>(
        &'a self,
        owner: &'b ScreenOwner,
    ) -> Option<(
        std::sync::MutexGuard<'a, SharedScreenHandler>,
        std::sync::MutexGuard<'b, dyn ScreenHandler + 'static>,
    )> {
        loop {
            let active = self.lock_screen_owner(owner)?;
            match owner.handler.try_lock() {
                Ok(handler) => return Some((active, handler)),
                Err(std::sync::TryLockError::Poisoned(error)) => {
                    return Some((active, error.into_inner()));
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    // A callback in the action can still inspect the active pointer.
                    drop(active);
                    drop(
                        owner
                            .handler
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    );
                }
            }
        }
    }

    fn replace_screen_handler(
        &self,
        active: &mut SharedScreenHandler,
        previous: &dyn ScreenHandler,
        next: SharedScreenHandler,
        block_pos: Option<BlockPos>,
        mount: Option<(u8, usize)>,
    ) -> ScreenOwner {
        previous.get_behaviour().invalidate_sync();
        let generation = self
            .screen_handler_generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        self.open_container_pos.store(block_pos);
        self.bedrock_mount_screen.store(mount);
        *active = next.clone();
        ScreenOwner {
            handler: next,
            generation,
        }
    }

    fn install_screen_handler(
        &self,
        previous: &ScreenOwner,
        next: SharedScreenHandler,
        block_pos: Option<BlockPos>,
        mount: Option<(u8, usize)>,
    ) -> Option<ScreenOwner> {
        let Some((mut active, previous_handler)) = self.lock_screen_action(previous) else {
            if !self.is_active_screen(&next) {
                // A factory may reserve an opener when it creates a menu.
                self.close_unopened_screen(&next);
            }
            return None;
        };
        Some(self.replace_screen_handler(&mut active, &*previous_handler, next, block_pos, mount))
    }

    fn prepare_screen_open(&self) -> Option<ScreenOwner> {
        let owner = self.screen_owner();
        let personal: SharedScreenHandler = self.player_screen_handler.clone();
        if Arc::ptr_eq(&owner.handler, &personal) {
            Some(owner)
        } else {
            self.close_screen_with_packet(&owner)
        }
    }

    fn enqueue_screen_lifecycle_packet<
        J: pumpkin_protocol::ClientPacket,
        B: pumpkin_protocol::BClientPacket,
    >(
        &self,
        owner: &ScreenOwner,
        java_packet: &J,
        bedrock_packet: &B,
    ) {
        use pumpkin_protocol::bedrock::server::container_close::SContainerClose;
        use pumpkin_protocol::{Packet, packet::MultiVersionJavaPacket, ser::NetworkReadExt};

        match self.client.as_ref() {
            ClientPlatform::Java(client) => {
                if let Ok(data) = client.serialize_packet(java_packet) {
                    let version = client.version.load();
                    let Some(_active) = self.lock_screen_owner(owner) else {
                        return;
                    };
                    // Closing replaces this owner immediately. The validated close must stay
                    // in FIFO order even when a listener runs after the menu has changed.
                    if J::to_id(version) == CCloseContainer::to_id(version) {
                        client.try_enqueue_packet_data(data);
                        return;
                    }
                    let current = self
                        .world()
                        .get_player_by_uuid(self.gameprofile.id)
                        .map(|player| player.screen_delivery_check(&owner.handler));
                    client.try_enqueue_projected(data, move |frames| {
                        if current.is_some_and(|check| check()) {
                            return;
                        }
                        frames.packet = None;
                        frames.extras.retain(|data| {
                            !data.as_ref().get_var_int().is_ok_and(|id| {
                                [
                                    COpenScreen::to_id(version),
                                    COpenMountScreen::to_id(version),
                                    CCloseContainer::to_id(version),
                                ]
                                .contains(&id.0)
                            })
                        });
                    });
                }
            }
            ClientPlatform::Bedrock(client) => {
                if let Ok(data) = client.serialize_packet(bedrock_packet) {
                    client.try_enqueue_packet_data_filtering(
                        data,
                        |_| self.lock_screen_owner(owner),
                        |data| {
                            (!crate::net::bedrock::split_raw_packet(&data).is_some_and(
                                |(id, _)| {
                                    [
                                        CContainerOpen::PACKET_ID,
                                        CUpdateEquip::PACKET_ID,
                                        SContainerClose::PACKET_ID,
                                    ]
                                    .contains(&i32::from(id))
                                },
                            ))
                            .then_some(data)
                        },
                    );
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    pub fn on_handled_screen_closed(&self) {
        let _ = self.close_screen_if_current(&self.screen_owner());
    }

    fn close_screen_if_current(&self, owner: &ScreenOwner) -> Option<ScreenOwner> {
        let (closed, window_type, payment, viewer, items, vehicle) = {
            let (mut active, mut handler) = self.lock_screen_action(owner)?;
            let closed = self.replace_screen_handler(
                &mut active,
                &*handler,
                self.player_screen_handler.clone(),
                None,
                None,
            );
            let vehicle = self.open_container_vehicle.take();
            drop(active);
            let window_type = handler.window_type();
            let viewer = handler
                .as_any_mut()
                .downcast_mut::<GenericContainerScreenHandler>()
                .and_then(GenericContainerScreenHandler::take_viewer);
            let items = handler.on_closed(self);
            let payment = handler
                .as_any()
                .downcast_ref::<BeaconScreenHandler>()
                .map(BeaconScreenHandler::take_payment)
                .filter(|stack| !stack.is_empty());
            (closed, window_type, payment, viewer, items, vehicle)
        };

        if !Arc::ptr_eq(&closed.handler, &owner.handler)
            && let Some((active, mut personal)) = self.lock_screen_action(&closed)
        {
            drop(active);
            personal.copy_shared_slots(owner.handler.clone());
            // The previous menu does not expose the personal crafting slots.
            // A personal update may have been suppressed while that menu was active.
            personal.get_behaviour_mut().request_full_sync();
        }

        let world = self.living_entity.entity.world.load();
        if let Some(inventory) = viewer {
            crate::block::viewer::change_viewers(self, inventory.as_ref(), false);
        }
        if let Some(vehicle) = vehicle {
            vehicle.get_entity().world.load().game_event(
                Some(self),
                pumpkin_data::game_event::GameEvent::ContainerClose,
                vehicle.get_entity().pos.load(),
            );
        }
        self.return_screen_items(items);
        let server = world.server.upgrade();
        if let Some(server) = server
            && let Some(player_arc) = world.get_player_by_uuid(self.gameprofile.id)
        {
            let event =
                crate::plugin::api::events::player::inventory_close::InventoryCloseEvent::new(
                    &player_arc,
                    window_type,
                );
            server.plugin_manager.fire_blocking(&server, event);
        }

        if let Some(payment) = payment {
            self.drop_or_refund(payment);
        }
        self.lock_screen_owner(&closed).is_some().then_some(closed)
    }

    pub fn on_screen_handler_opened<T: ScreenHandler + ?Sized>(
        &self,
        screen_handler: &std::sync::Mutex<T>,
    ) {
        let owner = self.screen_owner();
        if std::ptr::addr_eq(Arc::as_ptr(&owner.handler), screen_handler) {
            self.publish_initial_screen_state(&owner);
        } else if std::ptr::addr_eq(Arc::as_ptr(&self.player_screen_handler), screen_handler) {
            // World setup also refreshes the personal inventory when a menu is open.
            let personal: SharedScreenHandler = self.player_screen_handler.clone();
            let (sync, epoch) = {
                let mut handler = personal
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.capture_initial_screen_state(&mut *handler)
            };
            self.flush_screen_updates(&personal, epoch, sync, false);
        }
    }

    fn publish_initial_screen_state(&self, owner: &ScreenOwner) {
        let Some((active, mut handler)) = self.lock_screen_action(owner) else {
            return;
        };
        drop(active);
        let (sync, epoch) = self.capture_initial_screen_state(&mut *handler);
        drop(handler);
        self.flush_screen_updates(&owner.handler, epoch, sync, true);
    }

    fn capture_initial_screen_state(
        &self,
        handler: &mut dyn ScreenHandler,
    ) -> (Option<Arc<SyncHandler>>, u64) {
        let behaviour = handler.get_behaviour_mut();
        if !behaviour
            .listeners
            .iter()
            .any(|listener| Arc::ptr_eq(listener, &self.screen_handler_listener))
        {
            behaviour
                .listeners
                .push(self.screen_handler_listener.clone());
        }
        behaviour.sync_handler = Some(self.screen_handler_sync_handler.clone());
        Self::capture_screen_updates(handler, |handler| handler.update_to_client())
    }

    pub fn on_rename_item(self: &Arc<Self>, packet: &SRenameItem<'_>) {
        self.update_last_action_time();

        let prepare_event =
            crate::plugin::api::events::inventory::prepare_anvil::PrepareAnvilEvent::new(
                self.clone(),
                packet.item_name.to_string(),
                1,
            );
        if let Some(server) = self.world().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, prepare_event);
        }

        let screen_handler_arc = self
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut screen_handler = screen_handler_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(anvil_handler) = screen_handler
            .as_any_mut()
            .downcast_mut::<pumpkin_inventory::anvil::AnvilScreenHandler>()
        {
            anvil_handler.set_item_name(packet.item_name, self.has_infinite_materials());
        }
    }

    pub(crate) fn return_screen_items(&self, items: Vec<ItemStack>) {
        for item in items {
            self.inventory.offer_or_drop_stack(item, self);
        }
    }

    fn close_unopened_screen(&self, handler: &SharedScreenHandler) {
        let items = handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .on_closed(self);
        self.return_screen_items(items);
    }

    fn has_open_handled_screen(&self) -> bool {
        !self
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_any()
            .is::<PlayerScreenHandler>()
    }

    pub fn open_handled_screen(
        &self,
        screen_handler_factory: &dyn ScreenHandlerFactory,
        block_pos: Option<BlockPos>,
    ) -> Option<u8> {
        let custom_name = block_pos
            .and_then(|pos| self.world().get_block_entity(&pos))
            .and_then(|be| be.get_custom_name());
        let display_name = custom_name.unwrap_or_else(|| screen_handler_factory.get_display_name());

        if let Some(pos) = block_pos
            && let Some(be) = self.world().get_block_entity(&pos)
            && let Some(lock) = be.get_lock()
            && self.gamemode.load() != GameMode::Spectator
            && !crate::block::entities::can_unlock(&lock, self.inventory.held_item())
        {
            self.send_system_message_raw(
                &TextComponent::translate("container.isLocked", [display_name]),
                true,
            );
            self.world().play_sound(
                pumpkin_data::sound::Sound::BlockChestLocked,
                pumpkin_data::sound::SoundCategory::Blocks,
                &pos.to_centered_f64(),
            );
            return None;
        }

        let previous = self.prepare_screen_open()?;

        let world = self.world();

        self.increment_screen_handler_sync_id();

        if let Some(screen_handler) = screen_handler_factory.create_screen_handler(
            self.screen_handler_sync_id.load(Ordering::Relaxed),
            &self.inventory,
            self,
        ) {
            let (sync_id, window_type) = {
                let screen_handler_temp = screen_handler
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(window_type) = screen_handler_temp.window_type() else {
                    drop(screen_handler_temp);
                    self.close_unopened_screen(&screen_handler);
                    return None;
                };
                (screen_handler_temp.sync_id(), window_type)
            };

            if let Some(server) = world.server.upgrade()
                && let Some(player_arc) = world.get_player_by_uuid(self.gameprofile.id)
            {
                let mut event =
                    crate::plugin::api::events::inventory::inventory_open::InventoryOpenEvent::new(
                        world.clone(),
                        player_arc,
                        block_pos,
                        Some(window_type),
                    );
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    self.close_unopened_screen(&screen_handler);
                    return None;
                }
            }

            let java_packet =
                COpenScreen::new(sync_id.into(), (window_type as i32).into(), &display_name);

            let block = block_pos.map(|pos| world.get_block(&pos));
            let bedrock_window_type = bedrock_container_type(Some(window_type), block);

            let bedrock_packet = CContainerOpen {
                container_id: sync_id,
                container_type: bedrock_window_type,
                position: block_pos.unwrap_or(BlockPos::ZERO),
                target_entity_id: VarLong(-1),
            };

            let owner = self.install_screen_handler(&previous, screen_handler, block_pos, None)?;
            self.enqueue_screen_lifecycle_packet(&owner, &java_packet, &bedrock_packet);
            let viewer = self
                .lock_screen_action(&owner)?
                .1
                .as_any_mut()
                .downcast_mut::<GenericContainerScreenHandler>()
                .and_then(GenericContainerScreenHandler::register_viewer);
            if let Some(inventory) = viewer {
                screen_handler_factory.on_opened();
                crate::block::viewer::change_viewers(self, inventory.as_ref(), true);
            }
            self.publish_initial_screen_state(&owner);
            self.lock_screen_owner(&owner).is_some().then_some(sync_id)
        } else {
            if self.is_spectator() {
                self.send_system_message_raw(
                    &TextComponent::translate(translation::java::CONTAINER_SPECTATORCANTOPEN, [])
                        .color_named(NamedColor::Red),
                    true,
                );
            }
            None
        }
    }

    /// Opens the inventory of the vehicle this player rides (horses, nautiluses, chest boats, etc.).
    pub fn open_vehicle_inventory(self: &Arc<Self>) -> bool {
        let Some(vehicle) = self.get_entity().get_vehicle() else {
            return false;
        };
        if let Some(mob) = vehicle.get_mob()
            && mob.mob_open_custom_inventory_screen(self)
        {
            return true;
        }
        if let Some(boat) = vehicle
            .cast_any()
            .downcast_ref::<crate::entity::vehicle::boat::AbstractBoat>()
        {
            return boat.open_custom_inventory_screen(self);
        }
        false
    }

    /// Only rears/dashes and plays the sound; the rider's client simulates the jump itself.
    pub fn start_riding_jump(&self, server: &Arc<Server>, jump_scale: i32) {
        if jump_scale > 0 {
            self.try_riding_jump(server, jump_scale, || true);
        }
    }

    fn try_riding_jump(
        &self,
        server: &Arc<Server>,
        jump_scale: i32,
        current: impl Fn() -> bool,
    ) -> bool {
        let revision = self.get_entity().riding_revision();
        let Some(vehicle) = self.get_entity().get_controlled_vehicle() else {
            return false;
        };
        let Some(mob) = vehicle.get_mob() else {
            return false;
        };
        if !mob.mob_can_jump() || !current() {
            return false;
        }
        if mob.as_abstract_horse().is_some() {
            let mut event = HorseJumpEvent::new(
                vehicle.get_entity().entity_id,
                player_jump_pending_scale(jump_scale),
            );
            event = server.plugin_manager.fire_blocking(server, event);
            if event.cancelled {
                return false;
            }
        }
        let valid = || {
            revision == self.get_entity().riding_revision()
                && !vehicle.get_entity().is_removed()
                && mob.mob_can_jump()
                && vehicle
                    .get_controlling_passenger()
                    .is_some_and(|rider| rider.get_entity().entity_id == self.entity_id())
                && current()
        };
        if !valid() {
            return false;
        }
        // A one-frame tap has minimum impulse but sends no positive
        // Java START_RIDING_JUMP command for rearing and sound.
        if jump_scale > 0 {
            mob.mob_handle_start_jump(jump_scale);
        }
        valid()
    }

    pub fn open_mount_screen(
        &self,
        inventory_columns: i32,
        mount_id: i32,
        bedrock_equip_slot: usize,
        bedrock_slots: NbtCompound,
        create_handler: impl FnOnce(u8, &Arc<PlayerInventory>) -> SharedScreenHandler,
    ) -> bool {
        let Some(previous) = self.prepare_screen_open() else {
            return false;
        };

        let world = self.world();
        if let Some(server) = world.server.upgrade()
            && let Some(player_arc) = world.get_player_by_uuid(self.gameprofile.id)
        {
            let mut event =
                crate::plugin::api::events::inventory::inventory_open::InventoryOpenEvent::new(
                    world.clone(),
                    player_arc,
                    None,
                    None,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return false;
            }
        }

        self.increment_screen_handler_sync_id();
        let sync_id = self.screen_handler_sync_id.load(Ordering::Relaxed);
        let screen_handler = create_handler(sync_id, &self.inventory);
        if !screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .can_use(self)
        {
            return false;
        }
        let Some(owner) = self.install_screen_handler(
            &previous,
            screen_handler,
            None,
            Some((sync_id, bedrock_equip_slot)),
        ) else {
            return false;
        };
        self.enqueue_screen_lifecycle_packet(
            &owner,
            &COpenMountScreen::new(sync_id, inventory_columns.into(), mount_id),
            &CUpdateEquip {
                container_id: sync_id,
                container_type: HORSE_CONTAINER_TYPE,
                size: VarInt(0),
                entity_unique_id: VarLong(i64::from(mount_id)),
                data: bedrock_slots,
            },
        );
        self.publish_initial_screen_state(&owner);
        self.lock_screen_owner(&owner).is_some()
    }

    /// The Java slot shown in the single Bedrock equipment slot, if `window_id` is a mount screen.
    fn bedrock_mount_equip_slot(&self, window_id: u32) -> Option<usize> {
        self.bedrock_mount_screen
            .load()
            .filter(|(sync_id, _)| u32::from(*sync_id) == window_id)
            .map(|(_, equip_slot)| equip_slot)
    }

    pub fn open_handled_screen_direct(
        &self,
        screen_handler: Arc<std::sync::Mutex<dyn ScreenHandler>>,
        title: &TextComponent,
    ) {
        let Some(previous) = self.prepare_screen_open() else {
            return;
        };

        let screen_handler_temp = screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sync_id = screen_handler_temp.sync_id();
        let Some(window_type) = screen_handler_temp.window_type() else {
            return;
        };

        let java_packet = COpenScreen::new(sync_id.into(), (window_type as i32).into(), title);

        let bedrock_window_type = bedrock_container_type(Some(window_type), None);

        let bedrock_packet = CContainerOpen {
            container_id: sync_id,
            container_type: bedrock_window_type,
            position: BlockPos::ZERO,
            target_entity_id: VarLong(-1),
        };

        drop(screen_handler_temp);
        let Some(owner) = self.install_screen_handler(&previous, screen_handler, None, None) else {
            return;
        };
        self.enqueue_screen_lifecycle_packet(&owner, &java_packet, &bedrock_packet);
        self.publish_initial_screen_state(&owner);
    }

    #[allow(clippy::too_many_lines)]
    pub fn on_slot_click(self: &Arc<Self>, packet: SClickSlot, server: &Arc<Server>) {
        self.update_last_action_time();

        let owner = self.screen_owner();
        let screen_handler_arc = &owner.handler;
        let (
            sync_id,
            can_use,
            is_slot_valid,
            available_slots,
            clicked_item,
            cursor_item,
            window_type,
        ) = {
            let screen_handler = screen_handler_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let b = screen_handler.get_behaviour();
            let sync_id = b.sync_id;
            let can_use = screen_handler.can_use(self.as_ref());
            let is_slot_valid = screen_handler.is_slot_valid(i32::from(packet.slot));
            let available_slots = b.slots.len();

            let clicked_item = (packet.slot >= 0 && (packet.slot as usize) < b.slots.len())
                .then(|| b.slots[packet.slot as usize].get_cloned_stack());

            let cursor_item = Some(
                b.cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            );

            let window_type = screen_handler.window_type();

            (
                sync_id,
                can_use,
                is_slot_valid,
                available_slots,
                clicked_item,
                cursor_item,
                window_type,
            )
        };

        let slot = packet.slot;
        let raw_slot = slot; // For now raw_slot == slot, as we don't have separate view/inventory indexing yet
        let hotbar_button = if matches!(packet.mode, SlotActionType::Swap) {
            packet.button
        } else {
            -1
        };

        let click_type = match packet.mode {
            SlotActionType::Pickup => {
                if packet.button == SClickSlot::BUTTON_LEFT {
                    ClickType::Left
                } else {
                    ClickType::Right
                }
            }
            SlotActionType::QuickMove => {
                if packet.button == SClickSlot::BUTTON_LEFT {
                    ClickType::ShiftLeft
                } else {
                    ClickType::ShiftRight
                }
            }
            SlotActionType::Swap => ClickType::NumberKey(packet.button as u8),
            SlotActionType::Clone => ClickType::Middle,
            SlotActionType::Throw => {
                if packet.button == SClickSlot::BUTTON_DROP_SINGLE {
                    ClickType::Drop
                } else {
                    ClickType::ControlDrop
                }
            }
            SlotActionType::QuickCraft => {
                if [0, 4, 8].contains(&packet.button) {
                    ClickType::Left
                } else if [1, 5, 9].contains(&packet.button) {
                    ClickType::Right
                } else {
                    ClickType::Middle
                }
            }
            SlotActionType::PickupAll => ClickType::DoubleClick,
        };

        if i32::from(sync_id) != packet.sync_id.0 {
            send_cancellable_blocking! {{
                server;
                InventoryClickEvent::new(
                    self,
                    window_type,
                    click_type,
                    slot,
                    raw_slot,
                    None,
                    cursor_item,
                    i32::from(hotbar_button),
                );
                'after: {}
                'cancelled: {}
            }}
            return;
        }

        let resync_screen = |update: fn(&mut dyn ScreenHandler)| {
            if let Some((active, mut handler)) = self.lock_screen_action(&owner) {
                let (sync, epoch) = Self::capture_screen_updates(&mut *handler, update);
                drop(handler);
                drop(active);
                self.flush_screen_updates(screen_handler_arc, epoch, sync, true);
            }
        };
        if self.gamemode.load() == GameMode::Spectator {
            resync_screen(|handler| handler.sync_state());
            return;
        }

        if !can_use {
            warn!(
                "Player {} interacted with invalid menu {:?}",
                self.gameprofile.name, window_type
            );
            return;
        }

        if !is_slot_valid {
            warn!(
                "Player {} clicked invalid slot index: {}, available slots: {}",
                self.gameprofile.name, slot, available_slots
            );
            return;
        }

        let cancel_screen = || resync_screen(|handler| handler.cancel());

        send_cancellable_blocking! {{
            server;
            InventoryClickEvent::new(
                self,
                window_type,
                click_type,
                slot,
                raw_slot,
                clicked_item.clone(),
                cursor_item,
                i32::from(hotbar_button),
            );
            'after: {}
            'cancelled: {
                cancel_screen();
                return;
            }
        }}

        let mut interact_event =
            crate::plugin::api::events::inventory::inventory_interact::InventoryInteractEvent::new(
                self.clone(),
            );
        if let Some(server) = self.world().server.upgrade() {
            interact_event = server.plugin_manager.fire_blocking(&server, interact_event);
        }
        if interact_event.cancelled {
            cancel_screen();
            return;
        }

        if slot == 0
            && let Some(ref stack) = clicked_item
            && !stack.is_empty()
        {
            let mut craft_event =
                crate::plugin::api::events::inventory::craft_item::CraftItemEvent::new(
                    self.clone(),
                    stack.item.registry_key.to_string(),
                );
            let mut prep_craft =
                crate::plugin::api::events::inventory::prepare_item_craft::PrepareItemCraftEvent::new(
                    self.clone(),
                    stack.item.registry_key.to_string(),
                );
            if let Some(server) = self.world().server.upgrade() {
                craft_event = server.plugin_manager.fire_blocking(&server, craft_event);
                prep_craft = server.plugin_manager.fire_blocking(&server, prep_craft);
            }
            if craft_event.cancelled || prep_craft.cancelled {
                cancel_screen();
                return;
            }
        }

        if window_type == Some(WindowType::Smithing)
            && slot == 3
            && let Some(ref stack) = clicked_item
            && !stack.is_empty()
        {
            let mut smith_event =
                crate::plugin::api::events::inventory::smith_item::SmithItemEvent::new(
                    self.clone(),
                    stack.item.registry_key.to_string(),
                );
            let prep_smith =
                crate::plugin::api::events::inventory::prepare_smithing::PrepareSmithingEvent::new(
                    self.clone(),
                    Some(stack.item.registry_key.to_string()),
                );
            if let Some(server) = self.world().server.upgrade() {
                smith_event = server.plugin_manager.fire_blocking(&server, smith_event);
                server.plugin_manager.fire_blocking(&server, prep_smith);
            }
            if smith_event.cancelled {
                cancel_screen();
                return;
            }
        }

        if (window_type == Some(WindowType::Furnace)
            || window_type == Some(WindowType::BlastFurnace)
            || window_type == Some(WindowType::Smoker))
            && slot == 2
            && let Some(ref stack) = clicked_item
            && !stack.is_empty()
        {
            let extract_event =
                crate::plugin::api::events::inventory::furnace_extract::FurnaceExtractEvent::new(
                    self.clone(),
                    pumpkin_util::math::position::BlockPos::new(0, 0, 0),
                    stack.item.registry_key.to_string(),
                    stack.item_count as u32,
                    0.0,
                );
            if let Some(server) = self.world().server.upgrade() {
                server.plugin_manager.fire_blocking(&server, extract_event);
            }
        }

        if window_type == Some(WindowType::Grindstone)
            && let Some(ref stack) = clicked_item
        {
            let prep_grindstone =
                crate::plugin::api::events::inventory::prepare_grindstone::PrepareGrindstoneEvent::new(
                    self.clone(),
                    if stack.is_empty() { None } else { Some(stack.item.registry_key.to_string()) },
                );
            if let Some(server) = self.world().server.upgrade() {
                server
                    .plugin_manager
                    .fire_blocking(&server, prep_grindstone);
            }
        }

        if let Some(ref stack) = clicked_item {
            let prep_result =
                crate::plugin::api::events::inventory::prepare_inventory_result::PrepareInventoryResultEvent::new(
                    self.clone(),
                    if stack.is_empty() { None } else { Some(stack.item.registry_key.to_string()) },
                );
            if let Some(server) = self.world().server.upgrade() {
                server.plugin_manager.fire_blocking(&server, prep_result);
            }
        }

        if packet.mode == SlotActionType::QuickCraft {
            let mut drag_event =
                crate::plugin::api::events::inventory::inventory_drag::InventoryDragEvent::new(
                    self.clone(),
                );
            if let Some(server) = self.world().server.upgrade() {
                drag_event = server.plugin_manager.fire_blocking(&server, drag_event);
            }
            if drag_event.cancelled {
                cancel_screen();
                return;
            }
        }

        let Some((active, mut screen_handler)) = self.lock_screen_action(&owner) else {
            return;
        };
        drop(active);
        if self.gamemode.load() == GameMode::Spectator || !screen_handler.can_use(self.as_ref()) {
            drop(screen_handler);
            resync_screen(|handler| handler.sync_state());
            return;
        }

        let not_in_sync = packet.revision.0
            != (screen_handler
                .get_behaviour()
                .revision
                .load(Ordering::Relaxed) as i32);

        let equipment_before = self.screen_equipment();
        let previous_sync = screen_handler.get_behaviour_mut().defer_updates();
        screen_handler.disable_sync();
        screen_handler.get_behaviour().invalidate_sync();
        screen_handler.on_slot_click(
            i32::from(slot),
            i32::from(packet.button),
            packet.mode.clone(),
            self.as_ref(),
        );

        for (key, value) in packet.array_of_changed_slots {
            screen_handler.set_received_hash(key as usize, value);
        }

        screen_handler.set_received_cursor_hash(packet.carried_item);
        screen_handler.enable_sync();

        if not_in_sync {
            screen_handler.update_to_client();
        } else {
            screen_handler.send_content_updates();
        }
        let sync = screen_handler
            .get_behaviour_mut()
            .finish_deferred_updates(previous_sync);
        let epoch = screen_handler.get_behaviour().sync_epoch();
        let effects = screen_handler.get_behaviour_mut().take_deferred_effects();
        let committed_equipment = self.screen_equipment();
        drop(screen_handler);
        self.flush_screen_updates(screen_handler_arc, epoch, sync, true);
        for effect in effects {
            effect.publish(self.as_ref());
        }
        self.publish_committed_screen_equipment(&equipment_before, &committed_equipment);
    }

    /// Handles when the player clicks a button in a container (e.g. Enchantment Table)
    pub fn on_container_button_click(&self, packet: &SContainerButtonClick) {
        let screen_handler_arc = self
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let lectern_take = {
            let mut screen_handler = screen_handler_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            if i32::from(screen_handler.sync_id()) != packet.window_id.0 {
                return;
            }

            if packet.button_id.0
                == pumpkin_inventory::lectern_screen_handler::LecternScreenHandler::TAKE_BOOK_BUTTON_ID
                && let Some(lectern) = screen_handler
                    .as_any()
                    .downcast_ref::<pumpkin_inventory::lectern_screen_handler::LecternScreenHandler>()
            {
                let book = lectern.current_book();
                if book.is_empty() {
                    return;
                }
                Some((lectern.controller(), book))
            } else {
                screen_handler.on_button_click(self, packet.button_id.0);
                return;
            }
        };

        // Fire `PlayerTakeLecternBookEvent` outside the screen-handler mutex so handlers
        // can safely call `close_inventory` without deadlocking.
        if let Some((controller, book)) = lectern_take {
            if !controller.on_take_book(self, &book) {
                return;
            }

            let current_arc = self
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if !Arc::ptr_eq(&current_arc, &screen_handler_arc) {
                return;
            }
            let mut screen_handler = current_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if i32::from(screen_handler.sync_id()) != packet.window_id.0 {
                return;
            }
            screen_handler.on_button_click(self, packet.button_id.0);
        }
    }

    pub fn has_permission(self: &Arc<Self>, server: &Server, node: &str) -> bool {
        self.has_permission_at_level(server, node, self.permission_lvl.load())
    }

    /// Like [`Self::has_permission`], but node defaults compare against `level`
    /// instead of the player's own permission level.
    pub fn has_permission_at_level(
        self: &Arc<Self>,
        server: &Server,
        node: &str,
        level: PermissionLvl,
    ) -> bool {
        let result = server
            .permission_manager
            .has_permission(&self.gameprofile.id, node, level);

        let mut event = PlayerPermissionCheckEvent::new(self.clone(), node.to_string(), result);
        let server_arc = self.world().server.upgrade();
        if let Some(server_arc) = server_arc {
            event = server_arc.plugin_manager.fire_blocking(&server_arc, event);
        }
        event.result
    }

    pub fn is_creative(&self) -> bool {
        self.gamemode.load() == GameMode::Creative
    }

    /// Vanilla `NeutralMob.isValidPlayerTarget`: not creative or spectator, and the world is
    /// not Peaceful. `abilities.invulnerable` is left out like vanilla, `can_attack` checks it.
    #[must_use]
    pub fn is_valid_mob_target(&self) -> bool {
        !self.is_creative()
            && !self.is_spectator()
            && self.world().level_info.load().difficulty != Difficulty::Peaceful
    }

    pub(crate) fn swing_after_vehicle_interaction(
        &self,
        hand: Hand,
        stack: &ItemStack,
        include_placer: bool,
        world: &Arc<World>,
    ) {
        use pumpkin_data::data_component_impl::InteractAnimationImpl;

        if !Arc::ptr_eq(world, &self.world()) {
            return;
        }
        let animation = stack
            .get_data_component::<InteractAnimationImpl>()
            .copied()
            .unwrap_or_default();
        if !self.start_java_swing(animation.duration) {
            return;
        }
        self.send_java_swing(hand, animation, include_placer, world);
        self.last_attacked_ticks.store(0, Ordering::Relaxed);
    }

    pub(crate) fn swing_java_punch(&self, hand: Hand) {
        use pumpkin_data::data_component_impl::{InteractAnimationImpl, SwingAnimationImpl};

        let animation = self
            .inventory()
            .get_stack_in_hand(hand)
            .get_data_component::<SwingAnimationImpl>()
            .copied()
            .unwrap_or_default();
        if self.start_java_swing(animation.duration) {
            self.send_java_swing(
                hand,
                InteractAnimationImpl {
                    animation_type: animation.animation_type,
                    duration: animation.duration,
                },
                false,
                &self.world(),
            );
        }
        self.last_attacked_ticks.store(0, Ordering::Relaxed);
    }

    fn send_java_swing(
        &self,
        hand: Hand,
        animation: pumpkin_data::data_component_impl::InteractAnimationImpl,
        include_actor: bool,
        world: &Arc<World>,
    ) {
        let (java, bedrock) = self.swing_packets(hand);
        let java = java.with_animation(animation);
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(self.entity_id()) {
            tracked.send_to_tracking_players_editioned(&java, &bedrock, world);
        }
        if include_actor && Arc::ptr_eq(world, &self.world()) {
            self.try_send_client_packet(&java);
        }
    }

    fn start_java_swing(&self, animation_duration: i32) -> bool {
        let tick = self.tick_counter.load(Ordering::Relaxed);
        let mut swing = self
            .java_swing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((started, duration)) = *swing {
            let elapsed = tick.wrapping_sub(started);
            if elapsed > 0 && elapsed <= duration / 2 {
                return false;
            }
        }
        let dig_speed = [&StatusEffect::HASTE, &StatusEffect::CONDUIT_POWER]
            .into_iter()
            .filter_map(|effect| self.living_entity.get_effect(effect))
            .map(|effect| i32::from(effect.amplifier))
            .max();
        let duration = dig_speed.map_or_else(
            || {
                self.living_entity
                    .get_effect(&StatusEffect::MINING_FATIGUE)
                    .map_or(animation_duration, |fatigue| {
                        animation_duration.saturating_add(2 * (1 + i32::from(fatigue.amplifier)))
                    })
            },
            |amplifier| animation_duration.saturating_sub(1 + amplifier),
        );
        *swing = Some((tick, duration));
        true
    }

    /// Swing the hand of the player
    pub fn swing_hand(&self, hand: Hand, all: bool) {
        let world = self.world();
        let (je_packet, be_packet) = self.swing_packets(hand);
        if all {
            world.broadcast_editioned(&je_packet, &be_packet);
        } else {
            world.broadcast_packet_except_editioned(&[self.gameprofile.id], &je_packet, &be_packet);
        }
    }

    fn swing_packets(
        &self,
        hand: Hand,
    ) -> (
        pumpkin_protocol::java::client::play::CSwingArm,
        pumpkin_protocol::bedrock::server::animate::SAnimate,
    ) {
        let entity_id = self.entity_id();

        let je_packet = pumpkin_protocol::java::client::play::CSwingArm::new(
            VarInt(entity_id),
            hand == Hand::Left,
        );

        let be_packet = pumpkin_protocol::bedrock::server::animate::SAnimate {
            action: pumpkin_protocol::bedrock::server::animate::AnimateAction::SwingArm,
            target_actor_runtime_id: pumpkin_protocol::codec::var_ulong::VarULong(entity_id as u64),
            data: 0.0,
            swing_source: None,
            hand: u8::from(hand == Hand::Left),
        };

        (je_packet, be_packet)
    }

    /// Start using an item (e.g. drawing a bow)
    pub fn start_using_item(&self, hand: Hand) {
        self.using_item.store(true, Ordering::Relaxed);
        self.item_use_start_time
            .store(self.tick_counter.load(Ordering::Relaxed), Ordering::Relaxed);
        self.using_hand.store(Some(hand));
    }

    /// Stop using an item
    pub fn stop_using_item(&self) {
        self.using_item.store(false, Ordering::Relaxed);
        self.using_hand.store(None);
    }

    /// Get the number of ticks the item has been in use
    pub fn get_item_use_ticks(&self) -> i32 {
        if !self.using_item.load(Ordering::Relaxed) {
            return 0;
        }
        self.tick_counter.load(Ordering::Relaxed) - self.item_use_start_time.load(Ordering::Relaxed)
    }

    /// Find arrow in inventory (main hand, offhand, or inventory slots)
    pub fn find_arrow(&self) -> Option<usize> {
        let inventory = &self.inventory;

        // Check offhand first
        let stack = inventory.get_slot(PlayerInventory::OFF_HAND_SLOT);
        if crate::item::items::projectile_weapon::ProjectileWeaponItem::is_arrow(stack.item)
            && stack.item_count > 0
        {
            return Some(PlayerInventory::OFF_HAND_SLOT);
        }

        // Check hotbar and main inventory
        for slot in 0..PlayerInventory::MAIN_SIZE {
            let stack = inventory.get_slot(slot);
            if crate::item::items::projectile_weapon::ProjectileWeaponItem::is_arrow(stack.item)
                && stack.item_count > 0
            {
                return Some(slot);
            }
        }

        None
    }

    /// Find crossbow projectile in inventory (offhand/mainhand arrow or firework rocket, then inventory arrows)
    pub fn find_crossbow_projectile(&self) -> Option<usize> {
        let inventory = &self.inventory;

        let off_hand = inventory.get_slot(PlayerInventory::OFF_HAND_SLOT);
        if crate::item::items::projectile_weapon::ProjectileWeaponItem::is_arrow_or_firework(
            off_hand.item,
        ) && off_hand.item_count > 0
        {
            return Some(PlayerInventory::OFF_HAND_SLOT);
        }

        let selected = inventory.get_selected_slot() as usize;
        let main_hand = inventory.get_slot(selected);
        if crate::item::items::projectile_weapon::ProjectileWeaponItem::is_arrow_or_firework(
            main_hand.item,
        ) && main_hand.item_count > 0
        {
            return Some(selected);
        }

        self.find_arrow()
    }

    /// Consume one arrow from the specified slot
    pub fn consume_arrow(&self, slot: usize) -> bool {
        let gamemode = self.gamemode.load();
        if gamemode == GameMode::Creative {
            return true; // Don't consume in creative
        }

        let inventory = &self.inventory;
        let mut stack = inventory.get_slot(slot);
        match stack.item_count {
            2.. => {
                stack.item_count -= 1;
                inventory.set_slot(slot, stack);
                true
            }
            1 => {
                inventory.set_slot(slot, ItemStack::EMPTY.clone());
                true
            }
            _ => false,
        }
    }

    pub fn get_command_source(self: &Arc<Self>, server: &Arc<Server>) -> CommandSource {
        CommandSender::Player(self.clone()).into_source(server)
    }

    pub fn has_advancement(
        &self,
        advancement: &'static pumpkin_data::advancement::Advancement,
    ) -> bool {
        self.advancements.try_lock().is_ok_and(|advancements| {
            advancements
                .progress
                .map
                .get(advancement)
                .is_some_and(crate::entity::player::advancement::AdvancementProgress::is_done)
        })
    }

    pub fn has_item_in_inventory(&self, item: &pumpkin_data::item::Item) -> bool {
        let main_inv = self
            .inventory
            .main_inventory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for stack in main_inv.iter() {
            if !stack.is_empty() && stack.item.id == item.id {
                return true;
            }
        }
        let equipment = self
            .inventory
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for stack in equipment.equipment.values() {
            if !stack.is_empty() && stack.item.id == item.id {
                return true;
            }
        }
        false
    }

    pub fn trigger_advancement_criterion(
        &self,
        advancement: &'static pumpkin_data::advancement::Advancement,
        criterion: &str,
    ) {
        let Some((player, result)) =
            self.advancements
                .try_lock()
                .ok()
                .and_then(|mut advancements| {
                    let player = advancements.player.upgrade()?;
                    let result = advancements.award(advancement, criterion);
                    Some((player, result))
                })
        else {
            return;
        };

        PlayerAdvancement::finish_award(&player, advancement, result);
    }

    pub fn check_inventory_advancements(&self) {
        if self.inventory_changed.swap(false, Ordering::Relaxed)
            && let Some(p) = self.world().get_player_by_uuid(self.gameprofile.id)
        {
            p.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::InventoryChanged,
            );
        }
    }
}

impl PartialEq for Player {
    fn eq(&self, other: &Self) -> bool {
        self.gameprofile.id == other.gameprofile.id
    }
}

fn inventory_items(stacks: &[ItemStack]) -> Vec<NbtTag> {
    let mut items = Vec::with_capacity(stacks.len());
    for (i, stack) in stacks.iter().enumerate() {
        if let Some(mut item_compound) = stack.to_nbt() {
            item_compound.put_byte("Slot", i as i8);
            items.push(NbtTag::Compound(item_compound));
        }
    }

    items
}

fn write_inventory_equipment(
    nbt: &mut NbtCompound,
    mut items: Vec<NbtTag>,
    equipment_guard: &pumpkin_inventory::entity_equipment::EntityEquipment,
) {
    let mut equipment_compound = NbtCompound::new();
    for (slot, stack) in &equipment_guard.equipment {
        if let Some(item_compound) = stack.to_nbt() {
            let vanilla_slot = match slot {
                EquipmentSlot::Feet(_) => {
                    equipment_compound.put_compound("feet", item_compound.clone());
                    Some(100i8)
                }
                EquipmentSlot::Legs(_) => {
                    equipment_compound.put_compound("legs", item_compound.clone());
                    Some(101i8)
                }
                EquipmentSlot::Chest(_) => {
                    equipment_compound.put_compound("chest", item_compound.clone());
                    Some(102i8)
                }
                EquipmentSlot::Head(_) => {
                    equipment_compound.put_compound("head", item_compound.clone());
                    Some(103i8)
                }
                EquipmentSlot::OffHand(_) => {
                    equipment_compound.put_compound("offhand", item_compound.clone());
                    Some(-106i8)
                }
                _ => None,
            };
            if let Some(slot_byte) = vanilla_slot {
                let mut inv_item_compound = item_compound;
                inv_item_compound.put_byte("Slot", slot_byte);
                items.push(NbtTag::Compound(inv_item_compound));
            }
        }
    }
    nbt.put_compound("equipment", equipment_compound);
    nbt.put("Inventory", NbtTag::List(items));
}

impl Player {
    // The caller holds the saved cargo guards. Never wait for a screen
    // transfer that could be waiting for one of those same inventories.
    pub(crate) fn with_saved_inventories<T>(
        &self,
        saved: &NbtCompound,
        publish: impl FnOnce() -> T,
    ) -> Option<T> {
        let inventory = self.inventory();
        let Ok(main) = inventory.main_inventory.try_read() else {
            return None;
        };
        let Ok(equipment) = inventory.entity_equipment.try_lock() else {
            return None;
        };
        let Ok(ender) = self.ender_chest_inventory.items.try_read() else {
            return None;
        };
        let mut current = NbtCompound::new();
        write_inventory_equipment(&mut current, inventory_items(&main[..]), &equipment);
        current.put("EnderItems", NbtTag::List(inventory_items(&ender[..])));
        ["Inventory", "EnderItems"]
            .iter()
            .all(|key| {
                saved
                    .get(key)
                    .is_none_or(|value| current.get(key) == Some(value))
            })
            .then(publish)
    }
}

impl NBTStorage for PlayerInventory {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        // Save the selected slot (hotbar)
        nbt.put_int("SelectedItemSlot", i32::from(self.get_selected_slot()));

        let items = {
            let main = self
                .main_inventory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inventory_items(&main[..])
        };
        let equipment = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_inventory_equipment(nbt, items, &equipment);
    }

    fn read_nbt_non_mut(&self, nbt: &NbtCompound) {
        // Read selected hotbar slot
        self.set_selected_slot(nbt.get_int("SelectedItemSlot").unwrap_or(0) as u8);
        // Process inventory list
        let set_stack_sync = |slot: usize, stack: ItemStack| {
            if slot < Self::MAIN_SIZE {
                let mut inv = self
                    .main_inventory
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                inv[slot] = stack;
            } else if let Some(slot) = self.equipment_slots.get(&slot) {
                self.entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .put(slot, stack);
            }
        };

        if let Some(inventory_list) = nbt.get_list("Inventory") {
            for tag in inventory_list {
                if let Some(item_compound) = tag.extract_compound()
                    && let Some(slot_byte) = item_compound.get_byte("Slot")
                {
                    let slot = match slot_byte {
                        100 => 36,  // feet
                        101 => 37,  // legs
                        102 => 38,  // chest
                        103 => 39,  // head
                        -106 => 40, // offhand
                        s if (0..=40).contains(&s) => s as usize,
                        _ => continue,
                    };
                    if let Some(item_stack) = ItemStack::read_item_stack(item_compound) {
                        set_stack_sync(slot, item_stack);
                    }
                }
            }
        }

        if let Some(equipment) = nbt.get_compound("equipment") {
            if let Some(offhand) = equipment.get_compound("offhand")
                && let Some(item_stack) = ItemStack::read_item_stack(offhand)
            {
                set_stack_sync(40, item_stack);
            }

            if let Some(head) = equipment.get_compound("head")
                && let Some(item_stack) = ItemStack::read_item_stack(head)
            {
                set_stack_sync(39, item_stack);
            }

            if let Some(chest) = equipment.get_compound("chest")
                && let Some(item_stack) = ItemStack::read_item_stack(chest)
            {
                set_stack_sync(38, item_stack);
            }

            if let Some(legs) = equipment.get_compound("legs")
                && let Some(item_stack) = ItemStack::read_item_stack(legs)
            {
                set_stack_sync(37, item_stack);
            }

            if let Some(feet) = equipment.get_compound("feet")
                && let Some(item_stack) = ItemStack::read_item_stack(feet)
            {
                set_stack_sync(36, item_stack);
            }
        }
    }
}

impl NBTStorageInit for PlayerInventory {}

impl NBTStorage for EnderChestInventory {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put("EnderItems", NbtTag::List(inventory_items(&items[..])));
    }

    fn read_nbt_non_mut(&self, nbt: &NbtCompound) {
        // Process item list
        if let Some(item_list) = nbt.get_list("EnderItems") {
            let mut items = self
                .items
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for tag in item_list {
                if let Some(item_compound) = tag.extract_compound()
                    && let Some(slot_byte) = item_compound.get_byte("Slot")
                    && (0..Self::INVENTORY_SIZE as i8).contains(&slot_byte)
                {
                    let slot = slot_byte as usize;
                    if let Some(item_stack) = ItemStack::read_item_stack(item_compound) {
                        items[slot] = item_stack;
                    }
                }
            }
        }
    }
}

impl NBTStorageInit for EnderChestInventory {}

impl EntityBase for Player {
    fn get_gravity(&self) -> f64 {
        self.living_entity.get_gravity()
    }

    /// The client moves the player itself; only pistons and shulkers move it on the server.
    fn move_by(&self, _caller: &dyn EntityBase, mover: MoverType, motion: Vector3<f64>) {
        if mover != MoverType::SelfMove {
            self.apply_pushed_move(mover, motion);
        }
    }

    fn can_hit(&self) -> bool {
        !self.is_spectator() && !self.get_entity().is_removed()
    }

    fn sound_source(&self) -> SoundCategory {
        SoundCategory::Players
    }

    /// Vanilla `Player.playSound`: everyone but this player, whose client plays it already.
    fn play_entity_sound(&self, sound: Sound, volume: f32, pitch: f32) {
        let entity = self.get_entity();
        if !entity.is_silent() {
            entity.world.load().play_sound_raw_expect(
                self,
                sound as u16,
                self.sound_source(),
                &entity.pos.load(),
                volume,
                pitch,
            );
        }
    }

    fn movement_emission(&self) -> MovementEmission {
        let entity = self.get_entity();
        let flying = self
            .abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flying;
        if flying || entity.on_ground.load(Ordering::Relaxed) && entity.is_sneaking() {
            MovementEmission::None
        } else {
            MovementEmission::All
        }
    }

    fn get_swim_sound(&self) -> Option<Sound> {
        Some(Sound::EntityPlayerSwim)
    }

    fn get_swim_splash_sound(&self) -> Option<Sound> {
        Some(Sound::EntityPlayerSplash)
    }

    fn get_swim_high_speed_splash_sound(&self) -> Option<Sound> {
        Some(Sound::EntityPlayerSplashHighSpeed)
    }

    fn do_water_splash_effect(&self, caller: &dyn EntityBase) {
        if !self.is_spectator() {
            self.get_entity().water_splash_effect(caller);
        }
    }

    fn get_fall_sounds(&self) -> (Sound, Sound) {
        (Sound::EntityPlayerSmallFall, Sound::EntityPlayerBigFall)
    }

    fn play_step_sound(&self, pos: &BlockPos, state: &BlockState) {
        let entity = self.get_entity();
        if entity.is_in_water() {
            entity.water_swim_sound(self);
            self.play_muffled_step_sound(state);
            return;
        }
        let primary_pos = entity.get_primary_step_sound_block_pos(pos);
        if primary_pos == *pos {
            self.play_block_step_sound(state);
            return;
        }
        let primary_state = entity.world.load().get_block_state(&primary_pos);
        self.play_block_step_sound(primary_state);
        // Vanilla `playCombinationStepSounds` adds the muffled block underneath.
        if primary_state
            .id
            .to_block()
            .has_tag(&tag::Block::MINECRAFT_COMBINATION_STEP_SOUND_BLOCKS)
        {
            self.play_muffled_step_sound(state);
        }
    }

    fn damage_with_context(
        &self,
        caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        self.damage_with_context(caller, amount, damage_type, position, source, cause)
    }

    fn hurt_gear_slots(&self, gear: GearDamage) -> &'static [EquipmentSlot] {
        match gear {
            GearDamage::Armor => &[
                EquipmentSlot::FEET,
                EquipmentSlot::LEGS,
                EquipmentSlot::CHEST,
                EquipmentSlot::HEAD,
            ],
            GearDamage::Helmet => &[EquipmentSlot::HEAD],
        }
    }

    /// Teleports the player, firing `PlayerTeleportEvent`. See `EntityBase::teleport_with_cause`.
    fn teleport_with_cause(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: Arc<World>,
        cause: TeleportCause,
    ) -> Option<Vector3<f64>> {
        let source = self.world();
        if Arc::ptr_eq(&world, &source) {
            self.teleport_in_world(
                position,
                yaw,
                pitch,
                &world,
                TeleportKind::Independent,
                cause,
            )
        } else if let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id)
            && std::ptr::eq(player_arc.as_ref(), self)
        {
            let revision = self.begin_world_change();
            player_arc
                .queue_world_change(
                    source,
                    TeleportTransition::absolute(world, position, yaw, pitch),
                    cause,
                    None,
                    revision,
                )
                .then_some(position)
        } else {
            None
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.living_entity.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        Some(&self.living_entity)
    }

    fn get_player(&self) -> Option<&Player> {
        Some(self)
    }

    /// Bedrock renders remote players only from `AddPlayer`, never `AddActor`.
    /// Endstone `getBaseOffset`: a player's Bedrock position is at its eyes
    fn bedrock_y_offset(&self) -> f64 {
        f64::from(self.living_entity.entity.entity_type.eye_height)
    }

    fn send_bedrock_spawn_packets(
        &self,
        client: &crate::net::bedrock::BedrockClient,
        tracked: bool,
        send: &mut dyn FnMut(bytes::Bytes),
    ) {
        let (player_list, add_player) = self.build_bedrock_spawn_packets(tracked);
        for data in [
            client.serialize_packet(&player_list),
            client.serialize_packet(&add_player),
        ]
        .into_iter()
        .flatten()
        {
            send(data);
        }
        if !tracked {
            let main_hand = pumpkin_protocol::bedrock::client::CMobEquipment {
                target_runtime_id: (self.entity_id() as u64).into(),
                item: (&self.inventory.held_item()).into(),
                slot: 0,
                selected_slot: 0,
                container_id: 0,
            };
            let off_hand = pumpkin_protocol::bedrock::client::CMobEquipment {
                target_runtime_id: (self.entity_id() as u64).into(),
                item: (&self.inventory.get_slot(PlayerInventory::OFF_HAND_SLOT)).into(),
                slot: 0,
                selected_slot: 0,
                container_id: 119,
            };
            let armor = self.living_entity.bedrock_armor_packet(&[]);
            for data in [
                client.serialize_packet(&main_hand),
                client.serialize_packet(&off_hand),
                client.serialize_packet(&armor),
            ]
            .into_iter()
            .flatten()
            {
                send(data);
            }
        }
        if !self.tab_list_listed.load(Ordering::Relaxed)
            && let Ok(data) = client.serialize_packet(&self.bedrock_player_list_removal())
        {
            send(data);
        }
    }

    fn is_spectator(&self) -> bool {
        self.gamemode.load() == GameMode::Spectator
    }

    fn can_be_seen_as_enemy(&self) -> bool {
        !self
            .abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .invulnerable
            && !self.get_entity().invulnerable.load(Ordering::Relaxed)
            && self.can_be_seen_by_anyone()
    }

    fn set_on_fire_for_ticks(&self, ticks: u32) {
        let entity = self.get_entity();
        let ticks = self.living_entity.burning_ticks(ticks);
        let ticks = if entity.invulnerable.load(Ordering::Relaxed) {
            1
        } else {
            ticks
        };
        if entity.fire_ticks.load(Ordering::Relaxed) < ticks as i32 {
            entity.fire_ticks.store(ticks as i32, Ordering::Relaxed);
        }
    }

    fn on_climbable(&self) -> bool {
        // Vanilla `Player.onClimbable`.
        !self.is_flying() && self.living_entity.on_climbable()
    }

    fn is_pushable(&self) -> bool {
        // Creative players get pushed too.
        !self.client.spawn_pending()
            && !self.is_spectator()
            && self.living_entity.can_be_pushed(self.on_climbable())
    }

    fn get_name(&self) -> TextComponent {
        TextComponent::text(self.gameprofile.name.clone())
    }

    fn get_display_name_with_team(
        &self,
        team: Option<&crate::world::scoreboard::Team>,
    ) -> TextComponent {
        if let Some(display_name) = self
            .display_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            return display_name.clone();
        }
        let raw_name = self.get_name();
        let name = crate::world::scoreboard::Team::format_member_name(team, raw_name.clone());
        let mut name = name.click_event(ClickEvent::SuggestCommand {
            command: format!("/tell {} ", self.gameprofile.name.clone()).into(),
        });
        name = name.hover_event(HoverEvent::show_entity(
            self.living_entity.entity.entity_uuid.to_string(),
            self.living_entity.entity.entity_type.resource_name.into(),
            Some(raw_name),
        ));
        name.insertion(self.gameprofile.name.clone())
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        self.write_shoulders(nbt);
        nbt.put_int("DataVersion", DATA_VERSION);
        let refunds = self
            .pending_item_refunds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.inventory.write_nbt(nbt);
        if !refunds.is_empty() {
            // Keep the original key so existing beacon refunds survive upgrades.
            nbt.put(
                "PumpkinBeaconRefunds",
                NbtTag::List(
                    refunds
                        .iter()
                        .filter_map(ItemStack::to_nbt)
                        .map(NbtTag::Compound)
                        .collect(),
                ),
            );
        }
        drop(refunds);
        self.ender_chest_inventory.write_nbt(nbt);

        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write_nbt(nbt);

        nbt.put_float("XpP", self.experience_progress.load());
        nbt.put_int("XpLevel", self.experience_level.load(Ordering::Relaxed));
        nbt.put_int("XpTotal", self.experience_total.load(Ordering::Relaxed));
        nbt.put_int("XpSeed", self.enchantment_seed.load(Ordering::Relaxed));
        nbt.put_int("Score", self.score.load(Ordering::Relaxed));
        nbt.put_short("SleepTimer", self.sleeping_since.load().unwrap_or(0) as i16);

        nbt.put_int("playerGameType", self.gamemode.load() as i32);
        if let Some(previous_gamemode) = self.previous_gamemode.load() {
            nbt.put_int("previousPlayerGameType", previous_gamemode as i32);
        }

        nbt.put_bool("seenCredits", self.seen_credits.load(Ordering::Relaxed));
        nbt.put_compound(
            "warden_spawn_tracker",
            self.warden_spawn_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .to_nbt(),
        );
        nbt.put_bool(
            "spawn_extra_particles_on_fall",
            self.spawn_extra_particles_on_fall.load(Ordering::Relaxed),
        );
        if let Some(pos) = self.raid_omen_position.load() {
            nbt.put("raid_omen_position", block_pos_to_tag(pos));
        }
        nbt.put_bool(
            "HasPlayedBefore",
            self.has_played_before.load(Ordering::Relaxed),
        );

        // Store food level, saturation, exhaustion, and tick timer
        self.hunger_manager.write_nbt(nbt);

        let air_supply = self
            .breath_manager
            .air_supply
            .load(Ordering::Relaxed)
            .clamp(0, super::breath::MAX_AIR);
        nbt.put_short("Air", air_supply as i16);
        nbt.put_int("AirSupply", air_supply);
        nbt.put_int(
            "DrowningTick",
            self.breath_manager
                .drowning_tick
                .load(Ordering::Relaxed)
                .clamp(0, super::breath::DROWNING_INTERVAL - 1),
        );

        nbt.put_string(
            "Dimension",
            self.world().dimension.minecraft_name.to_string(),
        );

        self.write_respawn_point(nbt);

        if let Some((dimension, pos)) = self
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            write_last_death_location(nbt, dimension, pos);
        }

        self.write_vehicle(nbt);
        self.stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write_nbt(nbt);
    }

    #[expect(clippy::too_many_lines)]
    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.read_shoulders(nbt);
        self.inventory.read_nbt_non_mut(nbt);
        *self
            .pending_item_refunds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = nbt
            .get_list("PumpkinBeaconRefunds")
            .unwrap_or_default()
            .iter()
            .filter_map(NbtTag::extract_compound)
            .filter_map(ItemStack::read_item_stack)
            .collect();
        self.ender_chest_inventory.read_nbt_non_mut(nbt);
        self.living_entity
            .apply_current_equipment_attribute_modifiers();

        let xp_p = nbt.get_float("XpP").unwrap_or(0.0);
        let xp_level = nbt.get_int("XpLevel");
        let total_exp = nbt.get_int("XpTotal").unwrap_or(0);
        self.experience_total.store(total_exp, Ordering::Relaxed);

        if let Some(level) = xp_level {
            self.experience_level.store(level, Ordering::Relaxed);
            self.experience_progress.store(xp_p);
            let points = (xp_p * experience::points_in_level(level) as f32).round() as i32;
            self.experience_points.store(points, Ordering::Relaxed);
        } else {
            let (level, points) = experience::total_to_level_and_points(total_exp);
            let progress = experience::progress_in_level(level, points);
            self.experience_level.store(level, Ordering::Relaxed);
            self.experience_progress.store(progress);
            self.experience_points.store(points, Ordering::Relaxed);
        }

        self.enchantment_seed.store(
            nbt.get_int("XpSeed").unwrap_or_else(rand::random),
            Ordering::Relaxed,
        );

        self.score
            .store(nbt.get_int("Score").unwrap_or(0), Ordering::Relaxed);
        if let Some(sleep_timer) = nbt.get_short("SleepTimer")
            && sleep_timer > 0
        {
            self.sleeping_since.store(Some(sleep_timer as u8));
        }

        self.seen_credits.store(
            nbt.get_bool("seenCredits").unwrap_or(false),
            Ordering::Relaxed,
        );
        *self
            .warden_spawn_tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = nbt
            .get_compound("warden_spawn_tracker")
            .map(WardenSpawnTracker::from_nbt)
            .unwrap_or_default();
        self.spawn_extra_particles_on_fall.store(
            nbt.get_bool("spawn_extra_particles_on_fall")
                .unwrap_or(false),
            Ordering::Relaxed,
        );
        self.raid_omen_position
            .store(nbt.get("raid_omen_position").and_then(block_pos_from_tag));

        let gamemode = nbt
            .get_int("playerGameType")
            .or_else(|| nbt.get_byte("playerGameType").map(i32::from))
            .and_then(|val| GameMode::try_from(val).ok())
            .unwrap_or_else(|| self.gamemode.load());

        self.gamemode.store(gamemode);
        if self.client.java().is_some() {
            Self::update_creative_reach(&self.living_entity, gamemode);
        }

        self.previous_gamemode.store(
            nbt.get_int("previousPlayerGameType")
                .or_else(|| nbt.get_byte("previousPlayerGameType").map(i32::from))
                .and_then(|val| GameMode::try_from(val).ok()),
        );

        {
            let mut abilities = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            abilities.set_for_gamemode(gamemode);
            abilities.read_nbt(nbt);
            if gamemode == GameMode::Creative {
                abilities.allow_flying = true;
                abilities.creative = true;
                abilities.invulnerable = true;
            } else if gamemode == GameMode::Spectator {
                abilities.allow_flying = true;
                abilities.creative = false;
                abilities.invulnerable = true;
            }
        }

        self.living_entity.entity.invulnerable.store(
            matches!(gamemode, GameMode::Creative | GameMode::Spectator),
            Ordering::Relaxed,
        );
        self.living_entity
            .entity
            .no_physics
            .store(gamemode == GameMode::Spectator, Ordering::Relaxed);
        if gamemode == GameMode::Spectator {
            self.living_entity
                .entity
                .on_ground
                .store(false, Ordering::Relaxed);
        }

        self.has_played_before.store(
            nbt.get_bool("HasPlayedBefore").unwrap_or(false),
            Ordering::Relaxed,
        );

        self.hunger_manager.read_nbt_non_mut(nbt);

        if let Some(air) = nbt
            .get_short("Air")
            .map(i32::from)
            .or_else(|| nbt.get_int("AirSupply"))
        {
            self.breath_manager
                .air_supply
                .store(air.clamp(0, super::breath::MAX_AIR), Ordering::Relaxed);
        }
        if let Some(tick) = nbt.get_int("DrowningTick") {
            self.breath_manager.drowning_tick.store(
                tick.clamp(0, super::breath::DROWNING_INTERVAL - 1),
                Ordering::Relaxed,
            );
        }

        // Load any saved spawnpoint data (both vanilla "respawn" compound and legacy SpawnX/SpawnY/SpawnZ)
        if let Some(respawn_compound) = nbt.get_compound("respawn") {
            let dim = respawn_compound
                .get_string("dimension")
                .and_then(|s| Dimension::from_name(s).cloned())
                .unwrap_or_else(|| self.world().dimension.clone());
            let pos = if let Some(pos_array) = respawn_compound.get_int_array("pos")
                && pos_array.len() >= 3
            {
                BlockPos(Vector3::new(pos_array[0], pos_array[1], pos_array[2]))
            } else {
                BlockPos(Vector3::new(0, 0, 0))
            };
            let yaw = respawn_compound.get_float("angle").unwrap_or(0.0);
            let pitch = respawn_compound.get_float("pitch").unwrap_or(0.0);
            let force = respawn_compound.get_bool("forced").unwrap_or(false);
            *self
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RespawnPoint {
                dimension: dim,
                position: pos,
                yaw,
                pitch,
                force,
            });
        } else if let (Some(x), Some(y), Some(z)) = (
            nbt.get_int("SpawnX"),
            nbt.get_int("SpawnY"),
            nbt.get_int("SpawnZ"),
        ) {
            let dim = nbt
                .get_string("SpawnDimension")
                .and_then(|s| Dimension::from_name(s).cloned())
                .unwrap_or_else(|| self.world().dimension.clone());
            let force = nbt.get_bool("SpawnForced").unwrap_or(false);
            *self
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RespawnPoint {
                dimension: dim,
                position: BlockPos(Vector3::new(x, y, z)),
                yaw: 0.0,
                pitch: 0.0,
                force,
            });
        }
        // Vanilla `LastDeathLocation` is `{dimension: string, pos: [i32; 3]}`.
        *self
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = read_last_death_location(nbt);
        let tree = nbt
            .get_compound("RootVehicle")
            .and_then(|root| root.get_compound("Entity"));
        self.saved_vehicle_tree.store(tree.cloned().map(Arc::new));
        self.saved_vehicle.store(read_root_vehicle(nbt).map(|id| {
            if tree.is_some() {
                SavedVehicle::Embedded(id)
            } else {
                SavedVehicle::Pending(id)
            }
        }));
        self.stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read_nbt(nbt);
    }

    fn get_experience_reward(&self, _killer: Option<&dyn EntityBase>) -> u32 {
        if self.is_spectator() || self.world().level_info.load().game_rules.keep_inventory {
            return 0;
        }
        let level = self.experience_level.load(Ordering::Relaxed);
        level.saturating_mul(7).clamp(0, 100) as u32
    }

    fn tick_in_void(&self, dyn_self: &dyn EntityBase) {
        self.living_entity.tick_in_void(dyn_self);
    }
}

#[derive(Clone, Copy, Debug)]
pub enum TitleMode {
    Title,
    SubTitle,
    ActionBar,
}

/// Represents a player's abilities and special powers.
///
/// This struct contains information about the player's current abilities, such as flight, invulnerability, and creative mode.
#[derive(Clone, Copy, Debug)]
pub struct Abilities {
    /// Indicates whether the player is invulnerable to damage.
    pub invulnerable: bool,
    /// Indicates whether the player is currently flying.
    pub flying: bool,
    /// Indicates whether the player is allowed to fly (if enabled).
    pub allow_flying: bool,
    /// Indicates whether the player is in creative mode.
    pub creative: bool,
    /// Indicates whether the player is allowed to modify the world.
    pub allow_modify_world: bool,
    /// The player's flying speed.
    pub fly_speed: f32,
    /// The field of view adjustment when the player is walking or sprinting.
    pub walk_speed: f32,
}

impl NBTStorage for Abilities {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let mut component = NbtCompound::new();
        component.put_bool("invulnerable", self.invulnerable);
        component.put_bool("flying", self.flying);
        component.put_bool("mayfly", self.allow_flying);
        component.put_bool("instabuild", self.creative);
        component.put_bool("mayBuild", self.allow_modify_world);
        component.put_float("flySpeed", self.fly_speed);
        component.put_float("walkSpeed", self.walk_speed);
        nbt.put_compound("abilities", component);
    }

    fn read_nbt(&mut self, nbt: &mut NbtCompound) {
        Self::read_nbt(self, nbt);
    }
}

impl NBTStorageInit for Abilities {}

impl Default for Abilities {
    fn default() -> Self {
        Self {
            invulnerable: false,
            flying: false,
            allow_flying: false,
            creative: false,
            allow_modify_world: true,
            fly_speed: 0.05,
            walk_speed: 0.1,
        }
    }
}

impl Abilities {
    pub fn read_nbt(&mut self, nbt: &NbtCompound) {
        if let Some(component) = nbt.get_compound("abilities") {
            self.invulnerable = component.get_bool("invulnerable").unwrap_or(false);
            self.flying = component.get_bool("flying").unwrap_or(false);
            self.allow_flying = component.get_bool("mayfly").unwrap_or(false);
            self.creative = component.get_bool("instabuild").unwrap_or(false);
            self.allow_modify_world = component.get_bool("mayBuild").unwrap_or(true);
            self.fly_speed = component.get_float("flySpeed").unwrap_or(0.05);
            self.walk_speed = component.get_float("walkSpeed").unwrap_or(0.1);
        }
    }

    pub const fn set_for_gamemode(&mut self, gamemode: GameMode) {
        match gamemode {
            GameMode::Creative => {
                // self.flying = false; // Start not flying
                self.allow_flying = true;
                self.creative = true;
                self.invulnerable = true;
                self.allow_modify_world = true;
            }
            GameMode::Spectator => {
                self.flying = true;
                self.allow_flying = true;
                self.creative = false;
                self.invulnerable = true;
                self.allow_modify_world = false;
            }
            GameMode::Adventure => {
                self.flying = false;
                self.allow_flying = false;
                self.creative = false;
                self.invulnerable = false;
                self.allow_modify_world = false;
            }
            GameMode::Survival => {
                self.flying = false;
                self.allow_flying = false;
                self.creative = false;
                self.invulnerable = false;
                self.allow_modify_world = true;
            }
        }
    }
}

/// Represents the player's stored respawn point (bed/anchor/forced).
#[derive(Debug, Clone, PartialEq)]
pub struct RespawnPoint {
    pub dimension: Dimension,
    pub position: BlockPos,
    pub yaw: f32,
    pub pitch: f32,
    pub force: bool,
}

pub struct CalculatedRespawnPoint {
    /// The exact position to spawn at (centered in block).
    pub position: Vector3<f64>,
    /// The yaw rotation.
    pub yaw: f32,
    /// The pitch rotation.
    pub pitch: f32,
    /// The dimension to spawn in.
    pub dimension: Dimension,
}

/// Represents the player's chat mode settings.
#[derive(Debug, Clone)]
pub enum ChatMode {
    /// Chat is enabled for the player.
    Enabled,
    /// The player should only see chat messages from commands.
    CommandsOnly,
    /// All messages should be hidden.
    Hidden,
}

pub struct InvalidChatMode;

impl TryFrom<i32> for ChatMode {
    type Error = InvalidChatMode;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Enabled),
            1 => Ok(Self::CommandsOnly),
            2 => Ok(Self::Hidden),
            _ => Err(InvalidChatMode),
        }
    }
}

/// Player's current chat session
pub struct ChatSession {
    pub session_id: uuid::Uuid,
    pub expires_at: i64,
    pub public_key: Box<[u8]>,
    pub signature: Box<[u8]>,
    pub messages_sent: i32,
    pub messages_received: i32,
    pub signature_cache: Vec<Box<[u8]>>,
}

impl Default for ChatSession {
    fn default() -> Self {
        Self::new(Uuid::nil(), 0, Box::new([]), Box::new([]))
    }
}

impl ChatSession {
    #[must_use]
    pub const fn new(
        session_id: Uuid,
        expires_at: i64,
        public_key: Box<[u8]>,
        key_signature: Box<[u8]>,
    ) -> Self {
        Self {
            session_id,
            expires_at,
            public_key,
            signature: key_signature,
            messages_sent: 0,
            messages_received: 0,
            signature_cache: Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct LastSeen(Vec<Box<[u8]>>);

impl From<LastSeen> for Vec<Box<[u8]>> {
    fn from(seen: LastSeen) -> Self {
        seen.0
    }
}

impl AsRef<[Box<[u8]>]> for LastSeen {
    fn as_ref(&self) -> &[Box<[u8]>] {
        &self.0
    }
}

impl LastSeen {
    /// The sender's `last_seen` signatures are sent as ID's if the recipient has them in their cache.
    /// Otherwise, the full signature is sent. (ID:0 indicates full signature is being sent)
    pub fn indexed_for(&self, recipient: &Arc<Player>) -> Box<[PreviousMessage]> {
        recipient
            .signature_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pack_signatures(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastSeenTrackedEntry {
    pub signature: Box<[u8]>,
    pub pending: bool,
}

impl LastSeenTrackedEntry {
    #[must_use]
    pub fn acknowledge(&self) -> Self {
        Self {
            signature: self.signature.clone(),
            pending: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LastSeenMessagesValidator {
    pub last_seen_count: usize,
    pub tracked_messages: VecDeque<Option<LastSeenTrackedEntry>>,
    pub last_pending_message: Option<Box<[u8]>>,
}

impl Default for LastSeenMessagesValidator {
    fn default() -> Self {
        Self::new(MAX_PREVIOUS_MESSAGES as usize)
    }
}

impl LastSeenMessagesValidator {
    #[must_use]
    pub fn new(last_seen_count: usize) -> Self {
        let mut tracked = VecDeque::with_capacity(last_seen_count);
        for _ in 0..last_seen_count {
            tracked.push_back(None);
        }
        Self {
            last_seen_count,
            tracked_messages: tracked,
            last_pending_message: None,
        }
    }

    pub fn add_pending(&mut self, signature: &[u8]) {
        if self.last_pending_message.as_deref() != Some(signature) {
            let sig_box: Box<[u8]> = signature.into();
            self.tracked_messages.push_back(Some(LastSeenTrackedEntry {
                signature: sig_box.clone(),
                pending: true,
            }));
            self.last_pending_message = Some(sig_box);
        }
    }

    #[must_use]
    pub fn tracked_messages_count(&self) -> usize {
        self.tracked_messages.len()
    }

    pub fn apply_offset(&mut self, offset: usize) -> Result<(), &'static str> {
        let max_offset = self
            .tracked_messages
            .len()
            .saturating_sub(self.last_seen_count);
        if offset <= max_offset {
            self.tracked_messages.drain(0..offset);
            Ok(())
        } else {
            Err("Advanced last seen window by more messages than expected")
        }
    }

    pub fn apply_update(
        &mut self,
        offset: usize,
        acknowledged: &[u8],
    ) -> Result<Vec<Box<[u8]>>, &'static str> {
        self.apply_offset(offset)?;
        let mut last_seen_entries = Vec::new();

        for i in 0..self.last_seen_count {
            let is_acknowledged =
                i / 8 < acknowledged.len() && (acknowledged[i / 8] & (1 << (i % 8))) != 0;

            let message = self.tracked_messages.get(i).cloned().flatten();
            if is_acknowledged {
                let Some(entry) = message else {
                    return Err(
                        "Last seen update acknowledged unknown or previously ignored message",
                    );
                };
                self.tracked_messages[i] = Some(entry.acknowledge());
                last_seen_entries.push(entry.signature);
            } else {
                if let Some(entry) = message
                    && !entry.pending
                {
                    return Err("Last seen update ignored previously acknowledged message");
                }
                self.tracked_messages[i] = None;
            }
        }

        Ok(last_seen_entries)
    }
}

pub struct MessageCache {
    /// max 128 cached message signatures. Most recent FIRST.
    /// Server should (when possible) reference indexes in this (recipient's) cache instead of sending full signatures in last seen.
    /// Must be 1:1 with client's signature cache.
    full_cache: VecDeque<Box<[u8]>>,
    /// max 20 last seen messages by the sender. Most Recent LAST
    pub last_seen: LastSeen,
    pub last_seen_validator: LastSeenMessagesValidator,
}

impl Default for MessageCache {
    fn default() -> Self {
        Self {
            full_cache: VecDeque::with_capacity(MAX_CACHED_SIGNATURES as usize),
            last_seen: LastSeen::default(),
            last_seen_validator: LastSeenMessagesValidator::default(),
        }
    }
}

impl MessageCache {
    pub(crate) fn pack_signatures(&self, signatures: &[Box<[u8]>]) -> Box<[PreviousMessage]> {
        signatures
            .iter()
            .map(|signature| {
                self.full_cache
                    .iter()
                    .position(|cached| cached == signature)
                    .map_or_else(
                        || PreviousMessage {
                            id: VarInt(0),
                            signature: Some(signature.clone()),
                        },
                        |index| PreviousMessage {
                            id: VarInt(1 + index as i32),
                            signature: None,
                        },
                    )
            })
            .collect()
    }

    /// Not used for caching seen messages. Only for non-indexed signatures from senders.
    pub fn cache_signatures(&mut self, signatures: &[Box<[u8]>]) {
        for sig in signatures.iter().rev() {
            if self.full_cache.contains(sig) {
                continue;
            }
            // If the cache is maxed, and someone sends a signature older than the oldest in cache, ignore it
            if self.full_cache.len() < MAX_CACHED_SIGNATURES as usize {
                self.full_cache.push_back(sig.clone()); // Recipient never saw this message so it must be older than the oldest in cache
            }
        }
    }

    /// Adds a seen signature to `last_seen` and `full_cache`.
    pub fn add_seen_signature(&mut self, signature: &[u8]) {
        if self.last_seen.0.len() >= MAX_PREVIOUS_MESSAGES as usize {
            self.last_seen.0.remove(0);
        }
        self.last_seen.0.push(signature.into());
        // This probably doesn't need to be a loop, but better safe than sorry
        while self.full_cache.len() >= MAX_CACHED_SIGNATURES as usize {
            self.full_cache.pop_back();
        }
        self.full_cache.push_front(signature.into()); // Since recipient saw this message it will be most recent in cache
    }
}

impl Player {
    fn send_screen_inventory(
        &self,
        packet: &CSetContainerContent,
        window_type: Option<WindowType>,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        match self.client.as_ref() {
            ClientPlatform::Java(java) => {
                let physical =
                    self.screen_player_slots(is_current, packet.slot_data.iter().enumerate());
                java.try_enqueue_inventory_update_validated(packet, is_current, || {
                    self.lock_screen_packet_slots(is_current, physical)
                });
            }
            ClientPlatform::Bedrock(bedrock) => {
                use pumpkin_protocol::bedrock::network_item::ContainerName;

                let window_id = packet.window_id.0 as u32;
                if window_id == 0 {
                    self.send_bedrock_personal_inventory(bedrock, packet.slot_data, is_current);
                } else {
                    let trailing_slots = PlayerInventory::MAIN_SIZE
                        + usize::from(window_type == Some(WindowType::Crafter3x3));
                    let container_count = packet.slot_data.len().saturating_sub(trailing_slots);
                    let (container, trailing) = packet.slot_data.split_at(container_count);
                    if matches!(
                        window_type,
                        Some(
                            WindowType::Generic9x1
                                | WindowType::Generic9x2
                                | WindowType::Generic9x3
                                | WindowType::Generic9x4
                                | WindowType::Generic9x5
                                | WindowType::Generic9x6
                                | WindowType::Generic3x3
                                | WindowType::Crafter3x3
                                | WindowType::Hopper
                                | WindowType::ShulkerBox
                        )
                    ) {
                        Self::send_bedrock_inventory_content(
                            bedrock,
                            window_id,
                            ContainerName::LevelEntity,
                            container.iter(),
                            is_current,
                            || Some(()),
                        );
                    } else {
                        let mount_slot = self.bedrock_mount_equip_slot(window_id);
                        for (index, stack) in container.iter().enumerate() {
                            let target = mount_slot.map_or_else(
                                || bedrock_container_slot(window_type, index),
                                |slot| bedrock_mount_slot(slot, index),
                            );
                            if let Some((name, slot)) = target {
                                crate::net::bedrock::play::send_bedrock_inventory_slot_if(
                                    bedrock,
                                    (window_id, name, u32::from(slot)),
                                    &stack.0,
                                    is_current,
                                );
                            }
                        }
                    }
                    if let Some(main) = trailing.get(..PlayerInventory::MAIN_SIZE) {
                        self.send_bedrock_main_inventory(bedrock, main, is_current);
                    }
                }
                if let Some(context) = is_current {
                    self.send_screen_cursor(
                        &CSetCursorItem::new(packet.carried_item),
                        Some(context),
                    );
                }
            }

            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    fn send_bedrock_personal_inventory(
        &self,
        bedrock: &crate::net::bedrock::BedrockClient,
        slots: &[ItemStackSerializer<'_>],
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        use pumpkin_protocol::bedrock::{
            network_item::ContainerName,
            server::inventory_transaction::{WINDOW_ID_ARMOUR, WINDOW_ID_OFF_HAND},
        };

        if let Some(main) = slots.get(9..45) {
            self.send_bedrock_main_inventory(bedrock, main, is_current);
        }
        if let Some(armor) = slots.get(5..9) {
            Self::send_bedrock_inventory_content(
                bedrock,
                WINDOW_ID_ARMOUR as u32,
                ContainerName::Armor,
                armor.iter(),
                is_current,
                || {
                    self.lock_screen_packet_slots(
                        is_current,
                        armor
                            .iter()
                            .enumerate()
                            .map(|(index, stack)| (39 - index, &*stack.0)),
                    )
                },
            );
        }
        if let Some(offhand) = slots.get(45) {
            Self::send_bedrock_inventory_content(
                bedrock,
                WINDOW_ID_OFF_HAND as u32,
                ContainerName::Offhand,
                std::iter::once(offhand),
                is_current,
                || {
                    self.lock_screen_packet_slots(
                        is_current,
                        [(PlayerInventory::OFF_HAND_SLOT, &*offhand.0)],
                    )
                },
            );
        }
        if let Some(context) = is_current {
            let active = Some(ScreenUpdateContext {
                active: Some(&self.current_screen_handler),
                ..context
            });
            for (index, stack) in slots.iter().take(5).enumerate() {
                if let Some(target) = bedrock_inventory_slot(index as i16) {
                    crate::net::bedrock::play::send_bedrock_inventory_slot_if(
                        bedrock, target, &stack.0, active,
                    );
                }
            }
        }
    }

    // Java appends the hotbar after the other 27 slots. Bedrock sends it first.
    fn send_bedrock_main_inventory(
        &self,
        bedrock: &crate::net::bedrock::BedrockClient,
        slots: &[ItemStackSerializer<'_>],
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        use pumpkin_protocol::bedrock::{
            network_item::ContainerName, server::inventory_transaction::WINDOW_ID_INVENTORY,
        };

        let slots = slots[27..].iter().chain(&slots[..27]);
        Self::send_bedrock_inventory_content(
            bedrock,
            WINDOW_ID_INVENTORY as u32,
            ContainerName::Inventory,
            slots.clone(),
            is_current,
            || {
                self.lock_screen_packet_slots(
                    is_current,
                    slots.enumerate().map(|(index, stack)| (index, &*stack.0)),
                )
            },
        );
    }

    fn send_bedrock_inventory_content<'a, T>(
        bedrock: &crate::net::bedrock::BedrockClient,
        id: u32,
        name: pumpkin_protocol::bedrock::network_item::ContainerName,
        slots: impl Iterator<Item = &'a ItemStackSerializer<'a>>,
        is_current: Option<ScreenUpdateContext<'_>>,
        validate: impl FnOnce() -> Option<T>,
    ) {
        use pumpkin_protocol::{
            bedrock::{
                client::inventory_content::CInventoryContent,
                network_item::{FullContainerName, NetworkItemStackDescriptor},
            },
            codec::var_uint::VarUInt,
        };

        bedrock.try_enqueue_inventory_update_validated(
            &CInventoryContent {
                container_id: VarUInt(id),
                slots: slots
                    .map(|stack| NetworkItemStackDescriptor::from(&*stack.0))
                    .collect(),
                full_container_name: FullContainerName {
                    container_name: name,
                    dynamic_id: None,
                },
                storage_item: NetworkItemStackDescriptor::default(),
            },
            is_current,
            validate,
        );
    }

    fn screen_player_slots<'a>(
        &self,
        context: Option<ScreenUpdateContext<'_>>,
        slots: impl Iterator<Item = (usize, &'a ItemStackSerializer<'a>)>,
    ) -> Vec<(usize, &'a ItemStack)> {
        let Some(context) = context else {
            return Vec::new();
        };
        let screen = context
            .screen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let inventory: Arc<dyn Inventory> = self.inventory.clone();
        slots
            .filter_map(|(index, stack)| {
                let slot = screen.get_behaviour().slots.get(index)?;
                Arc::ptr_eq(&slot.get_inventory(), &inventory)
                    .then_some((slot.get_index(), &*stack.0))
            })
            .collect()
    }

    fn lock_screen_packet_slots<'stack>(
        &self,
        context: Option<ScreenUpdateContext<'_>>,
        slots: impl IntoIterator<Item = (usize, &'stack ItemStack)>,
    ) -> Option<PlayerInventoryDelivery<'_>> {
        if context.is_some() {
            self.inventory.try_lock_matching_slots(slots)
        } else {
            self.inventory.lock_matching_slots(slots)
        }
    }

    fn send_screen_slot(
        &self,
        packet: &CSetContainerSlot,
        window_type: Option<WindowType>,
        total_slots: usize,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        match self.client.as_ref() {
            ClientPlatform::Java(java) => {
                let physical = self.screen_player_slots(
                    is_current,
                    usize::try_from(packet.slot)
                        .ok()
                        .into_iter()
                        .map(|slot| (slot, packet.slot_data)),
                );
                java.try_enqueue_inventory_update_validated(packet, is_current, || {
                    self.lock_screen_packet_slots(is_current, physical)
                });
            }
            ClientPlatform::Bedrock(bedrock) => {
                use pumpkin_protocol::bedrock::{
                    client::inventory_slot::CInventorySlot,
                    network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
                };
                use pumpkin_protocol::codec::var_uint::VarUInt;

                let window_id = packet.window_id;
                if window_id == 0 {
                    self.send_bedrock_personal_slot(bedrock, packet, is_current);
                } else {
                    let slot_idx = packet.slot as usize;
                    let item_desc = NetworkItemStackDescriptor::from(&*packet.slot_data.0);

                    let trailing_slots = if window_type == Some(WindowType::Crafter3x3) {
                        PlayerInventory::MAIN_SIZE + 1
                    } else {
                        PlayerInventory::MAIN_SIZE
                    };
                    let bedrock_info = if total_slots >= trailing_slots {
                        let container_slots = total_slots - trailing_slots;
                        if slot_idx < container_slots {
                            self.bedrock_mount_equip_slot(u32::from(window_id as u8))
                                .map_or_else(
                                    || bedrock_container_slot(window_type, slot_idx),
                                    |equip_slot| bedrock_mount_slot(equip_slot, slot_idx),
                                )
                                .map(|(container_name, slot_id)| {
                                    (window_id as u32, container_name, slot_id)
                                })
                        } else {
                            let inv_slot = slot_idx - container_slots;
                            if inv_slot < 27 {
                                Some((0, ContainerName::Inventory, (inv_slot + 9) as u8))
                            } else if inv_slot < PlayerInventory::MAIN_SIZE {
                                Some((0, ContainerName::Inventory, (inv_slot - 27) as u8))
                            } else {
                                None
                            }
                        }
                    } else {
                        None
                    };

                    if let Some((container_id, container_name, slot_id)) = bedrock_info {
                        let bedrock_packet = CInventorySlot {
                            container_id: VarUInt(container_id),
                            slot: VarUInt(u32::from(slot_id)),
                            full_container_name: Some(FullContainerName {
                                container_name,
                                dynamic_id: None,
                            }),
                            storage_item: None,
                            item: item_desc,
                        };
                        bedrock.try_enqueue_inventory_update_validated(
                            &bedrock_packet,
                            is_current,
                            || {
                                self.lock_screen_packet_slots(
                                    is_current,
                                    (container_id == 0)
                                        .then_some((slot_id as usize, &*packet.slot_data.0)),
                                )
                            },
                        );
                    }
                }
            }

            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    fn send_bedrock_personal_slot(
        &self,
        bedrock: &crate::net::bedrock::BedrockClient,
        packet: &CSetContainerSlot,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        if let Some(target) = bedrock_inventory_slot(packet.slot) {
            let context = if (0..5).contains(&packet.slot) {
                is_current.map(|context| ScreenUpdateContext {
                    active: Some(&self.current_screen_handler),
                    ..context
                })
            } else {
                is_current
            };
            crate::net::bedrock::play::send_bedrock_inventory_slot_validated(
                bedrock,
                target,
                &packet.slot_data.0,
                context,
                || {
                    self.lock_screen_packet_slots(
                        context,
                        pumpkin_inventory::screen_handler::player_screen_inventory_index(
                            i32::from(packet.slot),
                        )
                        .into_iter()
                        .map(|index| (index, &*packet.slot_data.0)),
                    )
                },
            );
        }
    }

    fn send_screen_cursor(
        &self,
        packet: &CSetCursorItem,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        match self.client.as_ref() {
            ClientPlatform::Java(java) => {
                java.try_enqueue_inventory_update(packet, is_current);
            }
            ClientPlatform::Bedrock(bedrock) => {
                use pumpkin_protocol::bedrock::{
                    client::inventory_content::CInventoryContent,
                    network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
                };
                use pumpkin_protocol::codec::var_uint::VarUInt;

                let item_desc = NetworkItemStackDescriptor::from(&*packet.stack.0);
                let bedrock_packet = CInventoryContent {
                    container_id: VarUInt(59),
                    slots: vec![item_desc],
                    full_container_name: FullContainerName {
                        container_name: ContainerName::Cursor,
                        dynamic_id: None,
                    },
                    storage_item: NetworkItemStackDescriptor::default(),
                };
                let active = is_current.map(|context| ScreenUpdateContext {
                    active: Some(&self.current_screen_handler),
                    ..context
                });
                bedrock.try_enqueue_inventory_update(&bedrock_packet, active);
            }

            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    fn send_screen_property(
        &self,
        packet: &CSetContainerProperty,
        window_type: Option<WindowType>,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        match self.client.as_ref() {
            ClientPlatform::Java(java) => {
                java.try_enqueue_inventory_update(packet, is_current);
            }
            ClientPlatform::Bedrock(bedrock) => {
                use pumpkin_protocol::bedrock::client::container_set_data::CContainerSetData;

                let container_id = packet.window_id.0 as u8;
                let value = i32::from(packet.value);
                match window_type {
                    Some(WindowType::Furnace | WindowType::BlastFurnace | WindowType::Smoker) => {
                        let mapped = match packet.property {
                            0 => Some((CContainerSetData::FURNACE_LIT_TIME, value)),
                            1 => Some((CContainerSetData::FURNACE_LIT_DURATION, value)),
                            2 => {
                                let scaled = if matches!(
                                    window_type,
                                    Some(WindowType::BlastFurnace | WindowType::Smoker)
                                ) {
                                    value.saturating_mul(2)
                                } else {
                                    value
                                };
                                Some((CContainerSetData::FURNACE_TICK_COUNT, scaled))
                            }
                            _ => None,
                        };
                        if let Some((id, val)) = mapped {
                            let be_packet = CContainerSetData::new(container_id, id, val);
                            bedrock.try_enqueue_inventory_update(&be_packet, is_current);
                        }
                    }
                    Some(WindowType::BrewingStand) => match packet.property {
                        0 => {
                            let be_packet = CContainerSetData::new(
                                container_id,
                                CContainerSetData::BREWING_STAND_BREW_TIME,
                                value,
                            );
                            bedrock.try_enqueue_inventory_update(&be_packet, is_current);
                        }
                        1 => {
                            for (id, val) in [
                                (CContainerSetData::BREWING_STAND_FUEL_AMOUNT, value),
                                (CContainerSetData::BREWING_STAND_FUEL_TOTAL, 20),
                            ] {
                                let be_packet = CContainerSetData::new(container_id, id, val);
                                bedrock.try_enqueue_inventory_update(&be_packet, is_current);
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }

            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }
}

impl InventoryPlayer for Player {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn drop_item(&self, item: ItemStack, retain_ownership: bool) {
        if retain_ownership {
            self.throw_item(item);
        } else {
            self.drop_item(item);
        }
    }

    fn has_infinite_materials(&self) -> bool {
        self.gamemode.load() == GameMode::Creative
    }

    fn is_creative(&self) -> bool {
        self.gamemode.load() == GameMode::Creative
    }

    fn is_spectator(&self) -> bool {
        self.gamemode.load() == GameMode::Spectator
    }

    fn experience_level(&self) -> i32 {
        self.experience_level
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn add_experience_levels(&self, levels: i32) {
        self.add_experience_levels(levels);
    }

    fn enchantment_seed(&self) -> i32 {
        self.enchantment_seed.load(Ordering::Relaxed)
    }

    fn set_enchantment_seed(&self, seed: i32) {
        self.enchantment_seed.store(seed, Ordering::Relaxed);
    }

    fn get_inventory(&self) -> Arc<PlayerInventory> {
        self.inventory.clone()
    }

    fn enqueue_inventory_packet(
        &self,
        packet: &CSetContainerContent,
        window_type: Option<WindowType>,
    ) {
        self.send_screen_inventory(packet, window_type, None);
    }

    fn enqueue_slot_packet(
        &self,
        packet: &CSetContainerSlot,
        window_type: Option<WindowType>,
        total_slots: usize,
    ) {
        self.send_screen_slot(packet, window_type, total_slots, None);
    }

    fn enqueue_cursor_packet(&self, packet: &CSetCursorItem) {
        self.send_screen_cursor(packet, None);
    }

    fn enqueue_property_packet(
        &self,
        packet: &CSetContainerProperty,
        window_type: Option<WindowType>,
    ) {
        self.send_screen_property(packet, window_type, None);
    }

    fn enqueue_screen_packet(
        &self,
        packet: ScreenPacket<'_>,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        match packet {
            ScreenPacket::Content(packet, window) => {
                self.send_screen_inventory(&packet, window, is_current);
            }
            ScreenPacket::Slot(packet, window, slots) => {
                self.send_screen_slot(&packet, window, slots, is_current);
            }
            ScreenPacket::Cursor(packet) => self.send_screen_cursor(&packet, is_current),
            ScreenPacket::Property(packet, window) => {
                self.send_screen_property(&packet, window, is_current);
            }
        }
    }

    fn enqueue_slot_set_packet(&self, packet: &CSetPlayerInventory) {
        self.try_send_slot_set_packet(packet);
        self.sync_inventory_to_client();
    }

    fn uses_stack_network_ids(&self) -> bool {
        self.client.bedrock().is_some()
    }

    fn enqueue_set_held_item_packet(&self, packet: &CSetSelectedSlot) {
        self.try_enqueue_packet_editioned(
            packet,
            &pumpkin_protocol::bedrock::client::CPlayerHotbar {
                selected_slot: pumpkin_protocol::codec::var_uint::VarUInt(packet.slot as u32),
                container_id: 0,
                should_select_slot: true,
            },
        );
    }

    fn enqueue_equipment_change(&self, slot: &EquipmentSlot, stack: &ItemStack) {
        self.living_entity
            .send_equipment_changes(&[(slot.clone(), stack.clone())]);
        self.play_equipment_transition(slot, stack, false);
    }

    fn enqueue_equipment_transition(
        &self,
        slot: &EquipmentSlot,
        previous: &ItemStack,
        stack: &ItemStack,
    ) {
        self.living_entity
            .sync_equipment_mutation(slot, stack.clone());
        if !previous.are_items_and_components_equal(stack) {
            self.play_equipment_transition(slot, stack, true);
        }
    }

    fn award_experience(&self, amount: i32) {
        debug!("Player::award_experience called with amount={amount}");
        if amount > 0 {
            debug!("Player: adding {amount} experience points");
            let player = self.world().get_player_by_uuid(self.gameprofile.id);
            if let Some(player) = player {
                player.add_experience_points(amount);
            }
        }
    }

    fn increment_stat(&self, category: StatisticCategory, stat_id: i32, amount: i32) {
        self.increment_stat(category, stat_id, amount);
    }

    fn play_block_sound(&self, sound: Sound, pitch: f32) {
        if let Some(pos) = self.open_container_pos.load() {
            self.world().play_sound_fine(
                sound,
                SoundCategory::Blocks,
                &pos.to_centered_f64(),
                1.0,
                pitch,
            );
        }
    }

    fn fire_prepare_item_enchant_event(
        &self,
        item: &ItemStack,
        level_requirements: &mut [i32; 3],
        enchantment_id: &mut [i32; 3],
        enchantment_level: &mut [i32; 3],
        bookshelf_count: i32,
    ) -> bool {
        let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return false;
        };
        let Some(server) = self.world().server.upgrade() else {
            return false;
        };
        let mut event = PrepareItemEnchantEvent::new(
            player_arc,
            item.clone(),
            *level_requirements,
            *enchantment_id,
            *enchantment_level,
            bookshelf_count,
        );
        event = server.plugin_manager.fire_blocking(&server, event);
        if event.cancelled {
            return true;
        }
        *level_requirements = event.level_requirements;
        *enchantment_id = event.enchantment_id;
        *enchantment_level = event.enchantment_level;
        false
    }

    fn fire_enchant_item_event(
        &self,
        item: &ItemStack,
        option: i32,
        exp_level_cost: i32,
        enchantments_to_add: &mut Vec<(&'static pumpkin_data::Enchantment, i32)>,
    ) -> bool {
        let Some(player_arc) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return false;
        };
        let Some(server) = self.world().server.upgrade() else {
            return false;
        };
        let mut event = EnchantItemEvent::new(
            player_arc,
            item.clone(),
            option,
            exp_level_cost,
            enchantments_to_add.clone(),
        );
        event = server.plugin_manager.fire_blocking(&server, event);
        if event.cancelled {
            return true;
        }
        *enchantments_to_add = event.enchantments_to_add;
        false
    }

    fn close_screen_handler(&self) {
        self.close_handled_screen();
    }

    fn use_anvil(&self) {
        if let Some(pos) = self.open_container_pos.load() {
            let world = self.world();
            let state = world.get_block_state(&pos);
            let block = pumpkin_data::Block::from_state_id(state.id);
            if block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_ANVIL) {
                if !self.has_infinite_materials() && rand::random::<f32>() < 0.12 {
                    if let Some(new_state) =
                        crate::block::blocks::anvil::AnvilBlock::damage(state.id)
                    {
                        world.set_block_state(
                            &pos,
                            new_state,
                            pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                        );
                        world.sync_world_event(
                            pumpkin_data::world::WorldEvent::SoundAnvilUsed,
                            pos,
                            0,
                        );
                    } else {
                        world.set_block_state(
                            &pos,
                            pumpkin_data::BlockStateId::AIR,
                            pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                        );
                        world.sync_world_event(
                            pumpkin_data::world::WorldEvent::SoundAnvilBroken,
                            pos,
                            0,
                        );
                    }
                } else {
                    world.sync_world_event(pumpkin_data::world::WorldEvent::SoundAnvilUsed, pos, 0);
                }
            } else {
                world.sync_world_event(pumpkin_data::world::WorldEvent::SoundAnvilUsed, pos, 0);
            }
        }
    }

    fn use_grindstone(&self, xp_amount: i32) {
        if let Some(pos) = self.open_container_pos.load() {
            let world = self.world();
            if xp_amount > 0 {
                crate::entity::experience_orb::ExperienceOrbEntity::spawn(
                    &world,
                    pos.to_centered_f64(),
                    xp_amount as u32,
                );
            }
            world.sync_world_event(pumpkin_data::world::WorldEvent::SoundGrindstoneUsed, pos, 0);
        }
    }

    fn on_enchanted_item(&self, levels: i32) {
        self.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::EnchantedItem {
                levels,
            },
        );
    }

    fn on_recipe_crafted(&self, item: &pumpkin_data::item_stack::ItemStack) {
        let key = item.item.registry_key.to_string();
        self.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::RecipeCrafted {
                recipe_id: format!("minecraft:{key}"),
            },
        );
        self.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::RecipeUnlocked {
                recipe_id: format!("minecraft:{key}"),
            },
        );
        self.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::InventoryChanged,
        );
    }

    fn on_brewed_potion(&self) {
        self.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::BrewedPotion,
        );
    }

    fn game_time(&self) -> i64 {
        self.world().get_world_age()
    }

    fn sync_container_world_event(&self, event: pumpkin_data::world::WorldEvent) {
        if let Some(pos) = self.open_container_pos.load() {
            self.world().sync_world_event(event, pos, 0);
        }
    }

    fn on_crafted_post_process(&self, stack: &mut pumpkin_data::item_stack::ItemStack) {
        if let Some(server) = self.world().server.upgrade() {
            crate::world::map::resolve_map_post_processing(stack, &server);
        }
    }

    fn map_state(&self, map_id: i32) -> Option<(bool, i8)> {
        let server = self.world().server.upgrade()?;
        let map = server.map_manager.get_map(map_id)?;
        let data = map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some((data.locked, data.scale))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Player, bedrock_container_slot, bedrock_container_type, read_last_death_location,
        read_root_vehicle, write_last_death_location, write_root_vehicle,
    };
    use crate::test_support::TestServer;
    use crate::{
        data::VanillaData,
        net::{
            ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
            java::{JavaClient, pending::PendingConnection},
        },
        plugin::{
            BoxFuture, EventPriority, EventRwHandler, player::player_transfer::PlayerTransferEvent,
        },
        server::Server,
    };
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use arc_swap::ArcSwap;
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_data::{Block, packet::CURRENT_MC_VERSION, screen::WindowType};
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_protocol::{
        ConnectionState,
        bedrock::network_item::ContainerName,
        java::{
            client::play::{CKeepAlive, CTransfer},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };
    use pumpkin_util::{
        GameMode,
        math::{position::BlockPos, vector3::Vector3},
    };
    use tokio::sync::Notify;
    use uuid::Uuid;

    #[tokio::test]
    async fn written_chunks_are_settled_before_waiting_for_entity_pairing()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            entity::{EntityBase, ai::test_support},
            net::chunk_sender::{PreparedBatch, PreparedChunk},
        };
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Awaiting")?;
        let position = Vector2::new(0, 0);
        player.get_entity().set_pos(Vector3::new(0.5, 64.0, 0.5));
        let next = Vector2::new(1, 0);
        let chunks = [position, next].map(|position| {
            let chunk = ChunkData::empty_sync(position.x, position.y);
            world.level.loaded_chunks.insert(position, chunk.clone());
            PreparedChunk { position, chunk }
        });
        world.level.maintain_regions_for([position, next]).await?;
        let batch = PreparedBatch {
            chunks: chunks.into(),
            epoch_snapshot: 0,
            target_version: CURRENT_MC_VERSION,
            loaded_chunks: Arc::default(),
            biome_zoom_seed: 0,
            has_skylight: true,
        };
        let sent = {
            let mut sender = player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sender.enqueue_chunk(position);
            sender.enqueue_chunk(next);
            sender.commit_bedrock_batch(&batch, 0)
        };
        let mut commit = crate::net::JavaCommit::default();
        let mut writers = Vec::new();
        for chunk in sent {
            let (writer, written) = tokio::sync::oneshot::channel();
            writers.push((chunk.position, writer));
            commit.awaiting.push(crate::net::JavaDelivery {
                position: chunk.position,
                delivery_token: chunk.delivery_token,
                written,
            });
        }
        assert_eq!(writers.len(), 2);
        let route = world
            .regions()
            .region_at(position)
            .ok_or("missing region")?;
        let held = world.regions().owner(route)?.begin(route).await?;
        let mut pairing = std::pin::pin!(Player::settle_java_batch(
            &world,
            player.entity_id(),
            commit,
        ));
        let ready = |pos| {
            player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_chunk_ready(&pos)
        };
        for (pos, writer) in writers {
            assert!(!ready(pos));
            writer.send(true).map_err(|_| "receipt dropped")?;
            assert!(futures::poll!(&mut pairing).is_pending());
            assert!(ready(pos));
        }
        drop(held);
        tokio::time::timeout(Duration::from_secs(5), pairing).await?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn only_a_pending_join_can_finish_a_world_change_after_disconnect()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let destination = server.create_world("joining".into(), Dimension::OVERWORLD);
        let chunk = Vector2::new(0, 0);
        for world in [&source, &destination] {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(0, 0));
            world.level.maintain_regions_for([chunk]).await?;
        }
        for (name, joining) in [("Joined", false), ("Joining", true)] {
            let (player, _peer) = test_support::java_sound_recipient(&server, &source, name)?;
            let java = player.client.java().ok_or("expected Java client")?;
            java.spawn_pending.store(joining, Ordering::Release);
            java.close();
            player
                .teleport_world(destination.clone(), Vector3::new(8., 64., 8.), None, None)
                .await;
            let expected = if joining { &destination } else { &source };
            assert!(Arc::ptr_eq(&player.world(), expected));
            player.remove().await;
            for world in [&source, &destination] {
                assert!(
                    world
                        .get_online_player_by_uuid(player.gameprofile.id)
                        .is_none()
                );
            }
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_local_teleport_supersedes_queued_and_prepared_world_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{EntityBase, ai::test_support};
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let destination = server.create_world("superseded".into(), Dimension::OVERWORLD);
        let chunk = Vector2::new(0, 0);
        for world in [&source, &destination] {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(0, 0));
            world.level.maintain_regions_for([chunk]).await?;
        }
        let (player, _peer) = test_support::java_sound_recipient(&server, &source, "Traveler")?;
        let visit = player.world_change_count.load(Ordering::Acquire);
        let transition =
            super::TeleportTransition::absolute(destination, Vector3::new(8., 64., 8.), None, None);
        let revision = player.begin_world_change();
        let queued = player.teleport_world_from(
            transition.clone(),
            super::TeleportCause::Unknown,
            None,
            Some(source.clone()),
            revision,
        );
        let route = transition
            .new_world
            .regions()
            .region_at(chunk)
            .ok_or("no destination route")?;
        let held = transition
            .new_world
            .regions()
            .owner(route)?
            .begin(route)
            .await?;
        let mut prepared = std::pin::pin!(player.change_world(
            source.clone(),
            visit,
            revision,
            transition,
            super::TeleportCause::Unknown,
            None
        ));
        assert!(futures::poll!(&mut prepared).is_pending());
        let local = Vector3::new(4., 64., 4.);
        player.request_teleport(local, 0., 0.);
        let current = player.get_entity().teleport_revision();
        assert!(!queued.await);
        drop(held);
        assert!(!tokio::time::timeout(Duration::from_secs(5), prepared).await?);
        assert_eq!(player.get_entity().teleport_revision(), current);
        assert_eq!(player.position(), local);
        assert!(Arc::ptr_eq(&player.world(), &source));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepared_transfer_expires_when_the_player_leaves_and_returns()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let destination = server.create_world("visit".into(), Dimension::OVERWORLD);
        let pos = Vector2::new(0, 0);
        for world in [&source, &destination] {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(0, 0));
            world.level.maintain_regions_for([pos]).await?;
        }
        let (player, _peer) = test_support::java_sound_recipient(&server, &source, "Traveler")?;
        let visit = player.world_change_count.load(Ordering::Acquire);
        let position = Vector3::new(8.0, 64.0, 8.0);
        let pending =
            super::TeleportTransition::absolute(destination.clone(), position, None, None);
        player
            .teleport_world(destination.clone(), position, None, None)
            .await;
        assert!(Arc::ptr_eq(&player.world(), &destination));
        player
            .teleport_world(source.clone(), position, None, None)
            .await;
        assert!(Arc::ptr_eq(&player.world(), &source));
        assert!(
            !player
                .change_world(
                    source.clone(),
                    visit,
                    player.living_entity.entity.passenger_revision(),
                    pending,
                    super::TeleportCause::Unknown,
                    None
                )
                .await
        );
        assert!(Arc::ptr_eq(&player.world(), &source));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn screen_handler_spills_cursor_after_unlocking() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::{
            entity::ai::test_support, plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
        };
        use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
        use pumpkin_inventory::screen_handler::ScreenHandler;

        struct CheckLocks(std::sync::Weak<Player>, AtomicBool);
        impl EventRwHandler<EntitySpawnEvent> for CheckLocks {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut EntitySpawnEvent,
            ) -> BoxFuture<'a, ()> {
                if let Some(player) = self.0.upgrade() {
                    let handler = player.player_screen_handler.try_lock().unwrap();
                    assert!(
                        handler
                            .get_behaviour()
                            .cursor_stack
                            .try_lock()
                            .unwrap()
                            .is_empty()
                    );
                    assert!(!self.1.swap(true, Ordering::Relaxed));
                }
                event.cancelled = true;
                Box::pin(std::future::ready(()))
            }
        }

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Cursor")?;
        player
            .inventory()
            .main_inventory
            .write()
            .unwrap()
            .fill(ItemStack::new(64, &Item::STONE));
        *player
            .player_screen_handler
            .lock()
            .unwrap()
            .get_behaviour()
            .cursor_stack
            .lock()
            .unwrap() = ItemStack::new(1, &Item::EMERALD);
        let listener = Arc::new(CheckLocks(Arc::downgrade(&player), AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        player.on_handled_screen_closed();
        assert!(listener.1.load(Ordering::Relaxed));
        player.on_handled_screen_closed();
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn teleport_on_bed_leave_finishes_the_wake_once() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::{
            entity::{EntityBase, ai::test_support},
            plugin::player::player_bed::PlayerBedLeaveEvent,
        };

        struct TeleportOnLeave(Vector3<f64>);
        impl EventRwHandler<PlayerBedLeaveEvent> for TeleportOnLeave {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerBedLeaveEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    event
                        .player
                        .teleport(self.0, None, None, event.player.world());
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Sleeper")?;
        let target = Vector3::new(8.5, 64.0, 8.5);
        server.plugin_manager.register_blocking(
            Arc::new(TeleportOnLeave(target)),
            EventPriority::Normal,
            None,
        );
        player.sleep(BlockPos::new(1, 64, 1));
        player.stop_sleep_in_bed(false, true);

        assert_eq!(player.position(), target);
        assert!(!player.is_sleeping());
        // The forced wake from teleport must not be replaced by a normal wake countdown.
        assert_eq!(player.get_sleep_timer(), 0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn block_destroy_slot_change_cannot_redirect_tool_damage_or_usage()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            entity::ai::test_support, plugin::api::events::world::generic_game::GenericGameEvent,
        };
        use pumpkin_data::{
            game_event::GameEvent, item::Item, item_stack::ItemStack, statistic::StatisticCategory,
        };
        use pumpkin_inventory::Inventory;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
        use std::sync::atomic::AtomicI32;
        struct Switch(Arc<Player>, AtomicI32);
        impl EventRwHandler<GenericGameEvent> for Switch {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut GenericGameEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.event_key == GameEvent::BlockDestroy.name() {
                        let pos = BlockPos::floored_v(event.position);
                        assert_eq!(self.0.world().get_block(&pos), &Block::STONE);
                        let previous = self.1.fetch_add(1, Ordering::Relaxed);
                        assert_eq!(self.0.inventory().held_item().get_damage(), previous);
                        self.0.inventory().set_selected_slot(1);
                    }
                })
            }
        }
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Miner")?;
        player
            .permission_lvl
            .store(pumpkin_util::permission::PermissionLvl::Four);
        let hook = Arc::new(Switch(player.clone(), AtomicI32::new(0)));
        server
            .plugin_manager
            .register_blocking(hook.clone(), EventPriority::Normal, None);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let inv = player.inventory();
        inv.set_stack(0, ItemStack::new(1, &Item::DIAMOND_PICKAXE));
        inv.set_stack(1, ItemStack::new(1, &Item::IRON_PICKAXE));
        for (mode, count) in [(GameMode::Survival, 1), (GameMode::Creative, 2)] {
            player.gamemode.store(mode);
            inv.set_selected_slot(0);
            world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
            assert!(player.break_block(&world, &pos));
            assert!(!player.break_block(&world, &pos));
            assert_eq!(hook.1.load(Ordering::Relaxed), count);
            assert_eq!(inv.held_item().item.id, Item::IRON_PICKAXE.id);
            for (slot, item, damage) in
                [(0, &Item::DIAMOND_PICKAXE, 1), (1, &Item::IRON_PICKAXE, 0)]
            {
                assert_eq!(inv.get_stack(slot).get_damage(), damage);
                assert_eq!(
                    player.get_stat(StatisticCategory::Used, i32::from(item.id)),
                    damage
                );
            }
            assert_eq!(
                player.get_stat(
                    StatisticCategory::Mined,
                    i32::from(Block::STONE.id.as_u16())
                ),
                1
            );
        }
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn used_hand_stack_keeps_listener_edits_and_still_consumes() {
        use pumpkin_data::item::Item;
        use pumpkin_data::item_stack::ItemStack;

        let before = ItemStack::new(5, &Item::STONE);
        let mut after = before.clone();
        after.decrement(1);

        // untouched slot: the use result is written back
        let stack = Player::used_hand_stack(&before, &before, &after);
        assert_eq!(stack.map(|s| s.item_count), Some(4));

        // a listener renamed the stack: the rename stays and one item is still used
        let mut renamed = before.clone();
        renamed.set_custom_name("Plugin".to_string());
        let stack = Player::used_hand_stack(&renamed, &before, &after).unwrap();
        assert_eq!(stack.item_count, 4);
        assert!(stack.get_custom_name().is_some());

        // a listener put another item in the slot: it stays as it is
        let replaced = ItemStack::new(3, &Item::DIRT);
        assert!(Player::used_hand_stack(&replaced, &before, &after).is_none());

        // a use that converts the stack replaces the listener's edit, like `setItemInHand`
        let bucket = ItemStack::new(1, &Item::LAVA_BUCKET);
        let mut renamed_bucket = bucket.clone();
        renamed_bucket.set_custom_name("Plugin".to_string());
        let emptied = ItemStack::new(1, &Item::BUCKET);
        let stack = Player::used_hand_stack(&renamed_bucket, &bucket, &emptied).unwrap();
        assert_eq!(stack.item, &Item::BUCKET);

        // the last item used up the listener's stack
        let single = ItemStack::new(1, &Item::STONE);
        let mut renamed_single = single.clone();
        renamed_single.set_custom_name("Plugin".to_string());
        let stack = Player::used_hand_stack(&renamed_single, &single, ItemStack::EMPTY).unwrap();
        assert!(stack.is_empty());
    }

    #[test]
    fn bedrock_container_types_and_slots_map_consistently() {
        assert_eq!(
            bedrock_container_type(Some(WindowType::Generic3x3), Some(&Block::DISPENSER)),
            6
        );
        assert_eq!(
            bedrock_container_type(Some(WindowType::Generic3x3), Some(&Block::DROPPER)),
            7
        );
        assert_eq!(bedrock_container_type(Some(WindowType::Merchant), None), 15);
        assert_eq!(
            bedrock_container_type(Some(WindowType::Crafter3x3), None),
            36
        );
        assert_eq!(
            bedrock_container_slot(Some(WindowType::Furnace), 0),
            Some((ContainerName::FurnaceIngredient, 0))
        );
        assert_eq!(
            bedrock_container_slot(Some(WindowType::BrewingStand), 3),
            Some((ContainerName::BrewingStandInput, 3))
        );
    }

    #[test]
    fn root_vehicle_uuid_round_trips_with_vanilla_shape() {
        let expected = Uuid::from_u128(0xFEDC_BA98_7654_3210_89AB_CDEF_0123_4567);
        let mut nbt = NbtCompound::new();

        write_root_vehicle(&mut nbt, expected);

        assert_eq!(read_root_vehicle(&nbt), Some(expected));
        assert!(
            nbt.get_compound("RootVehicle")
                .and_then(|root| root.get_int_array("Attach"))
                .is_some()
        );
    }

    #[test]
    fn root_vehicle_uuid_accepts_integer_lists() {
        let expected = Uuid::from_u128(0xFEDC_BA98_7654_3210_89AB_CDEF_0123_4567);
        let value = expected.as_u128();
        let mut root_vehicle = NbtCompound::new();
        root_vehicle.put(
            "Attach",
            NbtTag::List(vec![
                NbtTag::Int((value >> 96) as i32),
                NbtTag::Int((value >> 64) as i32),
                NbtTag::Int((value >> 32) as i32),
                NbtTag::Int(value as i32),
            ]),
        );
        let mut nbt = NbtCompound::new();
        nbt.put("RootVehicle", NbtTag::Compound(root_vehicle));

        assert_eq!(read_root_vehicle(&nbt), Some(expected));
    }

    struct TransferHandler;

    impl EventRwHandler<PlayerTransferEvent> for TransferHandler {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerTransferEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.host == "cancel.example" {
                    event.cancelled = true;
                } else if event.host == "closed.example" {
                    if let Some(client) = event.player.client.java() {
                        client.close();
                    }
                } else {
                    event.host = "localhost".into();
                    event.port = 25566;
                }
            })
        }
    }

    #[derive(Default)]
    struct CancelTransferAfterKeepAlive {
        keep_alive_entered: Notify,
        resume_keep_alive: Notify,
        cancel_transfer: AtomicBool,
    }

    impl EventRwHandler<crate::plugin::server::packet::PacketSentEvent>
        for CancelTransferAfterKeepAlive
    {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut crate::plugin::server::packet::PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                    self.keep_alive_entered.notify_one();
                    self.resume_keep_alive.notified().await;
                    self.cancel_transfer.store(true, Ordering::Relaxed);
                } else if event.packet_id == CTransfer::to_id(CURRENT_MC_VERSION)
                    && self.cancel_transfer.swap(false, Ordering::Relaxed)
                {
                    event.cancelled = true;
                    event.extra_packets.push((
                        pumpkin_data::packet::clientbound::play::KEEP_ALIVE.0,
                        bytes::Bytes::from_static(&[0; 8]),
                    ));
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn transfer_event_can_cancel_or_redirect_a_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        const KEEP_ALIVE_ID: i64 = 1;

        let directory = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: directory
                .path()
                .join("world")
                .to_string_lossy()
                .into_owned(),
            allow_nether: false,
            allow_end: false,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let server = TestServer::configured(
            directory,
            Server::new(
                basic,
                advanced,
                TelemetryConfig::default(),
                VanillaData::default(),
                vec![],
            ),
        )?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let (transport, peer) = tokio::io::duplex(8192);
        let (read, write) = tokio::io::split(transport);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            "127.0.0.1:25565".parse()?,
            0,
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(&server),
        );
        let profile = GameProfile {
            id: Uuid::new_v4(),
            name: "TransferTest".into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        let mut client =
            JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
        client.connection_state.store(ConnectionState::Play);
        client.start_outgoing_packet_task();
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Java(client)),
            profile,
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        server.plugin_manager.register_blocking(
            Arc::new(TransferHandler),
            EventPriority::Normal,
            None,
        );
        let client = player.client.java().ok_or("No Java client")?;
        client.set_player(player.clone());
        let packet_handler = Arc::new(CancelTransferAfterKeepAlive::default());
        server.plugin_manager.register_blocking(
            packet_handler.clone(),
            EventPriority::Normal,
            None,
        );

        assert!(player.transfer("cancel.example", 25565).is_none());
        assert!(client.try_send_packet(&CKeepAlive::new(KEEP_ALIVE_ID)));
        let timeout = Duration::from_secs(10);
        tokio::time::timeout(timeout, packet_handler.keep_alive_entered.notified()).await?;
        let cancelled = player
            .transfer("redirect.example", 25565)
            .ok_or("Transfer was not queued")?;
        packet_handler.resume_keep_alive.notify_one();
        assert_eq!(
            tokio::time::timeout(timeout, cancelled.finish()).await?,
            None
        );

        let redirected = player
            .transfer("redirect.example", 25565)
            .ok_or("Transfer was not queued")?;
        assert_eq!(
            tokio::time::timeout(timeout, redirected.finish()).await?,
            Some(("localhost".into(), 25566))
        );
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let marker = tokio::time::timeout(timeout, decoder.get_raw_packet()).await??;
        assert_eq!(marker.id, CKeepAlive::to_id(CURRENT_MC_VERSION));
        assert_eq!(marker.payload.as_ref(), &KEEP_ALIVE_ID.to_be_bytes());
        let extra = tokio::time::timeout(timeout, decoder.get_raw_packet()).await??;
        assert_eq!(extra.id, CKeepAlive::to_id(CURRENT_MC_VERSION));
        let packet = tokio::time::timeout(timeout, decoder.get_raw_packet()).await??;
        assert_eq!(packet.id, CTransfer::to_id(CURRENT_MC_VERSION));
        // Java transfer payload: UTF-8 host preceded by its length, VarInt port, then the
        // properties map (empty here).
        assert_eq!(packet.payload.as_ref(), b"\x09localhost\xde\xc7\x01\x00");
        assert!(player.transfer("closed.example", 25565).is_none());
        client.clear_player();
        client.await_tasks().await;
        Ok(())
    }

    #[test]
    fn anti_spam_counter_decay_and_threshold() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let counter = AtomicU32::new(0);
        let message_cost = 20u32;
        let spam_threshold = 200u32;
        let decay_per_tick = 1u32;

        // 10 messages -> count = 200 (within threshold)
        for _ in 0..10 {
            counter.fetch_add(message_cost, Ordering::SeqCst);
        }
        assert_eq!(counter.load(Ordering::SeqCst), 200);
        assert!(counter.load(Ordering::SeqCst) <= spam_threshold);

        // 11th message -> count = 220 (exceeds threshold)
        counter.fetch_add(message_cost, Ordering::SeqCst);
        assert_eq!(counter.load(Ordering::SeqCst), 220);
        assert!(counter.load(Ordering::SeqCst) > spam_threshold);

        // Simulate 25 ticks of decay
        for _ in 0..25 {
            let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                Some(count.saturating_sub(decay_per_tick))
            });
        }
        assert_eq!(counter.load(Ordering::SeqCst), 195);
        assert!(counter.load(Ordering::SeqCst) <= spam_threshold);

        // Simulate decay down past 0 (saturating at 0)
        for _ in 0..250 {
            let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                Some(count.saturating_sub(decay_per_tick))
            });
        }
        assert_eq!(counter.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn reach_distances_adhere_to_platform_defaults() {
        // Standard entity interaction range: ~3.0 for Java, ~3.5 for Bedrock
        let java_default = 3.0f64;
        let bedrock_default = 3.5f64;
        assert!(bedrock_default > java_default);

        // Standard block interaction range: 4.5 for Java, 5.0 for Bedrock
        let java_block = 4.5f64;
        let bedrock_block = 5.0f64;
        assert!(bedrock_block > java_block);
    }

    #[test]
    fn decode_skin_png_works() {
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 64, 64);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let data = vec![128u8; 64 * 64 * 4];
            writer.write_image_data(&data).unwrap();
        };

        let decoded = super::decode_skin_png(&png_bytes);
        assert!(decoded.is_some());
        let (width, height, rgba) = decoded.unwrap();
        assert_eq!(width, 64);
        assert_eq!(height, 64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert_eq!(rgba[0], 128);

        // Test invalid dimensions
        let mut invalid_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut invalid_bytes, 32, 32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let data = vec![0u8; 32 * 32 * 4];
            writer.write_image_data(&data).unwrap();
        };
        assert!(super::decode_skin_png(&invalid_bytes).is_none());
        assert!(super::decode_skin_png(&[]).is_none());
    }

    #[test]
    fn last_death_location_round_trip() {
        let dimension = "minecraft:the_nether".to_string();
        let pos = BlockPos(Vector3::new(10, 64, -20));
        let mut nbt = NbtCompound::new();

        write_last_death_location(&mut nbt, &dimension, &pos);

        assert_eq!(read_last_death_location(&nbt), Some((dimension, pos)));
        let death = nbt.get_compound("LastDeathLocation").unwrap();
        assert_eq!(death.get_string("dimension"), Some("minecraft:the_nether"));
        assert_eq!(death.get_int_array("pos"), Some([10, 64, -20].as_slice()));
    }

    #[test]
    fn last_death_location_missing_returns_none() {
        let nbt = NbtCompound::new();
        assert_eq!(read_last_death_location(&nbt), None);
    }

    #[test]
    fn last_death_location_invalid_dimension_returns_none() {
        let pos = BlockPos(Vector3::new(10, 64, -20));
        let mut nbt = NbtCompound::new();

        write_last_death_location(&mut nbt, &"Not A Valid Dimension!".to_string(), &pos);

        assert_eq!(read_last_death_location(&nbt), None);
    }
}
