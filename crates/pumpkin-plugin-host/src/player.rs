//! Represents a player connected to the Minecraft server.

use crate::{
    HostContext, HostResult,
    advancement::{AdvancementProgress, find_advancement},
    common::{BlockPos, GameMode, Hand, Position},
    permission::PermissionLevel,
    status_effect::{StatusEffectInstance, StatusEffectType},
    uuid::Uuid,
    world::RayTraceBlockResult,
    world_living::EquipmentSlot,
};
use bytes::Bytes;
use pumpkin_core::{
    command::errors::{command_syntax_error::CommandSyntaxError, error_types::TemplateText},
    entity::{
        EntityBase,
        player::{
            Player as CorePlayer, TitleMode,
            advancement::{AdvancementAward, PlayerAdvancement},
        },
    },
    net::ClientPlatform,
    plugin::{
        api::events::{
            dialog::{dialog_clear::DialogClearEvent, dialog_show::DialogShowEvent},
            player::player_kick::PlayerKickEvent,
        },
        player::player_teleport::TeleportCause,
    },
    world::{
        World as CoreWorld,
        bossbar::{Bossbar, BossbarColor, BossbarDivisions, BossbarFlags},
    },
};
use pumpkin_data::{
    data_component_impl::EquipmentSlot as InternalEquipmentSlot,
    item_stack::{DamageResult, ItemStack as CoreItemStack},
    potion::Effect,
};
use pumpkin_inventory::{
    Clearable, Inventory as CoreInventory,
    generic_container_screen_handler::GenericContainerScreenHandler,
    player::{
        ender_chest_inventory::EnderChestInventory,
        player_inventory::PlayerInventory as CorePlayerInventory,
    },
    screen_handler::ScreenHandler,
};
use pumpkin_macros::api;
use pumpkin_protocol::{
    ConnectionState, IdOr, Label, Link as ProtocolLink, Property,
    bedrock::client::{
        PackIdVersion, TitleType,
        modal_form_request::CModalFormRequest,
        resource_packs_info::{CResourcePacksInfo, PackInfoData},
        set_actor_data::{
            CSetActorData, MetadataValue, PropertySyncData, SyncedActorDataList, entity_data_flag,
            entity_data_key,
        },
        set_title::CSetTitle,
        update_abilities::Ability,
    },
    codec::{
        item_stack_seralizer::ItemStackSerializer, var_int::VarInt, var_uint::VarUInt,
        var_ulong::VarULong,
    },
    java::client::{
        config::{CConfigClearDialog, CConfigShowDialog},
        dialog::{
            ActionButton as ProtocolActionButton, Dialog as ProtocolDialog, DialogAction,
            DialogBody as ProtocolDialogBody, DialogInput as ProtocolDialogInput, DialogLink,
            DialogNBT,
        },
        play::{
            CAddResourcePack, CClearTitle, CCustomChatCompletions, CCustomPayload, CDeleteChat,
            CEntitySoundEffect, CEntityStatus, CParticle, CPlayClearDialog, CPlayShowDialog,
            CPlayerLookAt, CRemoveResourcePack, CSetBlockDestroyStage, CSetContainerSlot,
            CSetEquipment,
        },
    },
};
use pumpkin_util::{
    math::{experience::points_in_level, position::BlockPos as InternalBlockPos, vector3::Vector3},
    translation::Locale,
};
use ref_cast::RefCast;
use std::{
    collections::HashMap,
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::Ordering},
};

pub const API_SINCE: &str = "0.1.0";

#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;
#[api(import = "world")]
pub type World = Arc<CoreWorld>;
#[api(import = "world")]
pub type Entity = Arc<dyn EntityBase>;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(import = "gui")]
pub type Gui = Arc<crate::gui::PluginGuiHandle>;
#[api(import = "gui")]
pub type InventoryView = crate::gui::InventoryViewState;
#[api(import = "gui")]
pub type ViewError = crate::gui::ViewError;

/// Functional vanilla workstation menus that can be opened without placing a world block.
#[api(since = "0.3.0")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workstation {
    Crafting,
    Stonecutter,
    Grindstone,
    Smithing,
    Loom,
    Cartography,
    Anvil,
}

/// A custom trade offer for a virtual merchant screen.
#[api(since = "0.3.0")]
pub struct MerchantOffer {
    /// Primary payment item stack (item, count, and components).
    pub cost_a: ItemStack,
    /// Optional secondary payment item stack.
    pub cost_b: Option<ItemStack>,
    /// Resulting item stack granted on trade.
    pub output: ItemStack,
    /// Maximum number of times this offer can be used before going out of stock.
    pub max_uses: u32,
    /// Current number of uses already consumed.
    pub uses: u32,
    /// Merchant experience awarded per trade.
    pub xp: u32,
    /// Demand price multiplier.
    pub price_multiplier: f32,
    /// Current demand modifier.
    pub demand: i32,
    /// Special price adjustment (discounts or markups).
    pub special_price_diff: i32,
    /// Whether completing the trade awards player XP.
    pub reward_exp: bool,
}
#[api(import = "scoreboard")]
pub type Scoreboard = crate::scoreboard::ScoreboardProvider;
#[api(import = "scoreboard")]
pub type BedrockScoreboard = Arc<CorePlayer>;
#[api(import = "inventory")]
pub type Inventory = crate::inventory::InventoryProvider;
#[api(import = "inventory")]
pub type PlayerInventory = Arc<CorePlayer>;

#[api(import = "world", mapped)]
pub type RayTraceEntityResult = crate::world::RayTraceEntityResult;
#[api(import = "forms", mapped)]
pub type Form = crate::forms::Form;
#[api(import = "java-dialogs", mapped)]
pub type Dialog = crate::java_dialogs::Dialog;
#[api(
    import = "java-packets",
    name = "clientbound-packet",
    alias = "java-packet",
    mapped
)]
pub type JavaPacket = Option<Bytes>;
#[api(
    import = "bedrock-packets",
    name = "clientbound-packet",
    alias = "bedrock-packet",
    mapped
)]
pub type BedrockPacket = Option<Bytes>;
#[api(import = "damage-types")]
pub type DamageType = pumpkin_data::damage::DamageType;
#[api(import = "statistics", generate_from)]
pub type StatisticCategory = pumpkin_data::statistic::StatisticCategory;
#[api(import = "statistics", generate_from)]
pub type CustomStatistic = pumpkin_data::statistic::CustomStatistic;
#[api(import = "sounds")]
pub type Sound = crate::world::Sound;
#[api(import = "sounds")]
pub type SoundCategory = pumpkin_data::sound::SoundCategory;
#[api(import = "particles")]
pub type Particle = crate::world::Particle;
#[api(import = "entity-statuses", generate_from)]
pub type EntityStatus = pumpkin_data::entity_status::EntityStatus;

fn lock_ignore_poison<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Represents per-player weather condition overrides.
#[api(mirror = pumpkin_core::entity::player::PlayerWeather)]
#[derive(Clone, Copy)]
pub enum PlayerWeather {
    Clear,
    Downfall,
}

/// Types of projectiles that can be launched by a player.
#[api]
#[derive(Clone, Copy)]
pub enum ProjectileType {
    Arrow,
    Snowball,
    Egg,
    EnderPearl,
    SplashPotion,
    Fireball,
    SmallFireball,
    Trident,
    WindCharge,
}

/// Types of clientbound game events.
#[api(mirror = pumpkin_protocol::java::client::play::GameEvent)]
#[derive(Clone, Copy)]
pub enum ClientGameEvent {
    NoRespawnBlockAvailable,
    BeginRaining,
    EndRaining,
    ChangeGameMode,
    WinGame,
    DemoEvent,
    ArrowHitPlayer,
    RainLevelChange,
    ThunderLevelChange,
    PlayPufferfishStringSound,
    PlayElderGuardianMobAppearance,
    EnabledRespawnScreen,
    LimitedCrafting,
    StartWaitingChunks,
}

/// Built-in known server link types displayed in the client Escape pause menu.
#[api(mirror = pumpkin_protocol::LinkType)]
#[derive(Clone, Copy)]
pub enum KnownServerLink {
    BugReport,
    CommunityGuidelines,
    Support,
    Status,
    Feedback,
    Community,
    Website,
    Forums,
    News,
    Announcements,
}

/// Label for a server link: either a built-in standard link type or a custom text component.
#[api]
pub enum ServerLinkLabel {
    Known(KnownServerLink),
    Custom(TextComponent),
}

/// Represents a server link entry with a label and destination URL.
#[api]
pub struct ServerLink {
    pub label: ServerLinkLabel,
    pub url: String,
}

impl<'a> From<&'a ServerLink> for ProtocolLink<'a> {
    fn from(link: &'a ServerLink) -> Self {
        let label = match &link.label {
            ServerLinkLabel::Known(known) => Label::BuiltIn((*known).into()),
            ServerLinkLabel::Custom(text) => Label::TextComponent(Box::new(text.clone())),
        };
        Self::new(label, &link.url)
    }
}

/// Various abilities a player can have.
#[api]
#[derive(Clone, Copy)]
pub struct PlayerAbilities {
    /// Whether the player is invulnerable to damage.
    pub invulnerable: bool,
    /// Whether the player is currently flying.
    pub flying: bool,
    /// Whether the player is allowed to fly.
    pub allow_flying: bool,
    /// Whether the player is in creative mode.
    pub creative: bool,
    /// Whether the player can modify the world.
    pub allow_modify_world: bool,
    /// The speed at which the player flies.
    pub fly_speed: f32,
    /// The speed at which the player walks.
    pub walk_speed: f32,
}

/// Represents a player's skin textures and metadata.
#[api]
pub struct PlayerSkin {
    /// The base64-encoded texture data (usually JSON containing skin/cape URLs).
    pub value: String,
    /// The optional signature for the texture data.
    pub signature: Option<String>,
}

/// Represents which skin parts are visible.
#[api(flags)]
#[derive(Clone, Copy)]
pub struct SkinParts {
    pub cape: bool,
    pub jacket: bool,
    pub left_sleeve: bool,
    pub right_sleeve: bool,
    pub left_pants_leg: bool,
    pub right_pants_leg: bool,
    pub hat: bool,
}

impl From<u8> for SkinParts {
    fn from(mask: u8) -> Self {
        Self {
            cape: mask & 0x01 != 0,
            jacket: mask & 0x02 != 0,
            left_sleeve: mask & 0x04 != 0,
            right_sleeve: mask & 0x08 != 0,
            left_pants_leg: mask & 0x10 != 0,
            right_pants_leg: mask & 0x20 != 0,
            hat: mask & 0x40 != 0,
        }
    }
}

impl From<SkinParts> for u8 {
    fn from(parts: SkinParts) -> Self {
        Self::from(parts.cape)
            | (Self::from(parts.jacket) << 1)
            | (Self::from(parts.left_sleeve) << 2)
            | (Self::from(parts.right_sleeve) << 3)
            | (Self::from(parts.left_pants_leg) << 4)
            | (Self::from(parts.right_pants_leg) << 5)
            | (Self::from(parts.hat) << 6)
    }
}

/// Represents the various abilities a Bedrock Edition player can have.
#[api]
#[derive(Clone, Copy)]
pub enum BedrockAbility {
    /// Whether the player can build.
    Build,
    /// Whether the player can mine blocks.
    Mine,
    /// Whether the player can use doors and switches.
    DoorsAndSwitches,
    /// Whether the player can open containers.
    OpenContainers,
    /// Whether the player can attack other players.
    AttackPlayers,
    /// Whether the player can attack mobs.
    AttackMobs,
    /// Whether the player can use operator commands.
    OperatorCommands,
    /// Whether the player can teleport.
    Teleport,
    /// Whether the player is invulnerable.
    Invulnerable,
    /// Whether the player is currently flying.
    Flying,
    /// Whether the player is allowed to fly.
    MayFly,
    /// Whether the player has instant build (creative).
    Instabuild,
    /// Whether the player can use lightning-related abilities.
    Lightning,
    /// The speed at which the player flies.
    FlySpeed,
    /// The speed at which the player walks.
    WalkSpeed,
    /// Whether the player is muted.
    Muted,
    /// Whether the player is a world builder.
    WorldBuilder,
    /// Whether the player has no-clip enabled.
    NoClip,
    /// Whether the player is a privileged builder.
    PrivilegedBuilder,
    /// The speed at which the player flies vertically.
    VerticalFlySpeed,
}

impl From<BedrockAbility> for Ability {
    fn from(ability: BedrockAbility) -> Self {
        match ability {
            BedrockAbility::Build => Self::Build,
            BedrockAbility::Mine => Self::Mine,
            BedrockAbility::DoorsAndSwitches => Self::DoorsAndSwitches,
            BedrockAbility::OpenContainers => Self::OpenContainers,
            BedrockAbility::AttackPlayers => Self::AttackPlayers,
            BedrockAbility::AttackMobs => Self::AttackMobs,
            BedrockAbility::OperatorCommands => Self::OperatorCommands,
            BedrockAbility::Teleport => Self::Teleport,
            BedrockAbility::Invulnerable => Self::Invulnerable,
            BedrockAbility::Flying => Self::Flying,
            BedrockAbility::MayFly => Self::MayFly,
            BedrockAbility::Instabuild => Self::Instabuild,
            BedrockAbility::Lightning => Self::Lightning,
            BedrockAbility::FlySpeed => Self::FlySpeed,
            BedrockAbility::WalkSpeed => Self::WalkSpeed,
            BedrockAbility::Muted => Self::Muted,
            BedrockAbility::WorldBuilder => Self::WorldBuilder,
            BedrockAbility::NoClip => Self::NoClip,
            BedrockAbility::PrivilegedBuilder => Self::PrivilegedBuilder,
            BedrockAbility::VerticalFlySpeed => Self::VerticalFlySpeed,
        }
    }
}

/// Represents the various status flags a Bedrock Edition entity can have.
/// These flags control client-side rendering and behavior.
#[api]
#[derive(Clone, Copy)]
pub enum BedrockStatusFlag {
    /// Whether the entity is currently on fire.
    OnFire,
    /// Whether the entity is sneaking.
    Sneaking,
    /// Whether the entity is riding another entity.
    Riding,
    /// Whether the entity is sprinting.
    Sprinting,
    /// Whether the entity is using an item (e.g., eating, blocking).
    UsingItem,
    /// Whether the entity is invisible.
    Invisible,
    /// Whether the entity is tempted by an item.
    Tempted,
    /// Whether the entity is in love (breeding).
    InLove,
    /// Whether the entity is saddled.
    Saddled,
    /// Whether the entity is powered (e.g., charged creeper).
    Powered,
    /// Whether the entity is ignited.
    Ignited,
    /// Whether the entity is a baby.
    Baby,
    /// Whether the entity is currently converting to another type.
    Converting,
    /// Whether the entity is in a critical state.
    Critical,
    /// Whether to show the entity's name tag.
    ShowName,
    /// Whether to always show the entity's name tag.
    AlwaysShowName,
    /// Whether the entity has no AI.
    NoAi,
    /// Whether the entity is silent.
    Silent,
    /// Whether the entity is climbing a wall.
    WallClimbing,
    /// Whether the entity is climbing.
    Climb,
    /// Whether the entity is swimming.
    Swim,
    /// Whether the entity is flying.
    Fly,
    /// Whether the entity is walking.
    Walk,
    /// Whether the entity is resting.
    Resting,
    /// Whether the entity is sitting.
    Sitting,
    /// Whether the entity is angry.
    Angry,
    /// Whether the entity is interested.
    Interested,
    /// Whether the entity is charged.
    Charged,
    /// Whether the entity is tamed.
    Tamed,
    /// Whether the entity is orphaned.
    Orphaned,
    /// Whether the entity is leashed.
    Leashed,
    /// Whether the entity is sheared.
    Sheared,
    /// Whether the entity is gliding (elytra).
    Gliding,
    /// Whether the entity is an elder (e.g., elder guardian).
    Elder,
    /// Whether the entity is moving.
    Moving,
    /// Whether the entity is breathing.
    Breathing,
    /// Whether the entity has a chest (e.g., donkey).
    Chested,
    /// Whether the entity is stackable.
    Stackable,
    /// Whether to show the bottom of the entity.
    ShowBottom,
    /// Whether the entity is standing.
    Standing,
    /// Whether the entity is shaking.
    Shaking,
    /// Whether the entity is idling.
    Idling,
    /// Whether the entity is casting (e.g., evoker).
    Casting,
    /// Whether the entity is charging an attack.
    Charging,
    /// Whether the entity is controlled by a keyboard.
    KeyboardControlled,
    /// Whether the entity is performing a power jump.
    PowerJump,
    /// Whether the entity is dashing.
    Dash,
    /// Whether the entity is lingering.
    Lingering,
    /// Whether the entity has collision.
    HasCollision,
    /// Whether the entity has gravity.
    HasGravity,
    /// Whether the entity is immune to fire.
    FireImmune,
    /// Whether the entity is dancing.
    Dancing,
    /// Whether the entity is enchanted.
    Enchanted,
    /// Whether a trident will return to the entity.
    ReturnTrident,
    /// Whether the container is private.
    ContainerPrivate,
    /// Whether the entity is transforming.
    Transforming,
    /// Whether the entity damages nearby mobs.
    DamageNearbyMobs,
    /// Whether the entity is swimming.
    Swimming,
    /// Whether the entity has been bribed.
    Bribed,
    /// Whether the entity is pregnant.
    Pregnant,
    /// Whether the entity is laying an egg.
    LayingEgg,
    /// Whether a passenger can pick up the entity.
    PassengerCanPick,
    /// Whether the entity is transitioning to sitting.
    TransitionSitting,
    /// Whether the entity is eating.
    Eating,
    /// Whether the entity is laying down.
    LayingDown,
    /// Whether the entity is sneezing.
    Sneezing,
    /// Whether the entity is trusting.
    Trusting,
    /// Whether the entity is rolling.
    Rolling,
    /// Whether the entity is scared.
    Scared,
    /// Whether the entity is in scaffolding.
    InScaffolding,
    /// Whether the entity is over scaffolding.
    OverScaffolding,
    /// Whether the entity is descending through a block.
    DescendThroughBlock,
    /// Whether the entity is blocking.
    Blocking,
    /// Whether the entity is transitioning to blocking.
    TransitionBlocking,
    /// Whether the entity is blocked using a shield.
    BlockedUsingShield,
    /// Whether the entity is blocked using a damaged shield.
    BlockedUsingDamagedShield,
    /// Whether the entity is sleeping.
    Sleeping,
    /// Whether the entity wants to wake up.
    WantsToWake,
    /// Whether the entity shows interest in trading.
    TradeInterest,
    /// Whether the entity can break doors.
    DoorBreaker,
    /// Whether the entity is breaking an obstruction.
    BreakingObstruction,
    /// Whether the entity can open doors.
    DoorOpener,
    /// Whether the entity is a captain (raid).
    Captain,
    /// Whether the entity is stunned.
    Stunned,
    /// Whether the entity is roaring.
    Roaring,
    /// Whether the entity has a delayed attack.
    DelayedAttack,
    /// Whether the entity is avoiding mobs.
    AvoidingMobs,
    /// Whether the entity is avoiding a block.
    AvoidingBlock,
    /// Whether the entity is facing a target for a ranged attack.
    FacingTargetToRangeAttack,
    /// Whether the entity is hidden when invisible.
    HiddenWhenInvisible,
    /// Whether the entity is in a UI.
    InUi,
    /// Whether the entity is stalking.
    Stalking,
    /// Whether the entity is emoting.
    Emoting,
    /// Whether the entity is celebrating.
    Celebrating,
    /// Whether the entity is admiring (piglin).
    Admiring,
    /// Whether the entity is celebrating a special event.
    CelebratingSpecial,
    /// Whether the entity is out of control.
    OutOfControl,
    /// Whether the entity is performing a ram attack.
    RamAttack,
    /// Whether the entity is playing dead.
    PlayingDead,
    /// Whether the entity is in an ascending block.
    InAscendingBlock,
    /// Whether the entity is over a descending block.
    OverDescendingBlock,
    /// Whether the entity is croaking (frog).
    Croaking,
    /// Whether the entity is digesting a mob.
    DigestMob,
    /// Whether the entity has a jump goal.
    JumpGoal,
    /// Whether the entity is emerging.
    Emerging,
    /// Whether the entity is sniffing.
    Sniffing,
    /// Whether the entity is digging.
    Digging,
    /// Whether the entity is performing a sonic boom.
    SonicBoom,
    /// Whether the entity has a dash timeout.
    HasDashTimeout,
    /// Whether the entity is pushed towards the closest space.
    PushTowardsClosestSpace,
    /// Whether the entity is scenting.
    Scenting,
    /// Whether the entity is rising.
    Rising,
    /// Whether the entity is feeling happy.
    FeelingHappy,
    /// Whether the entity is searching.
    Searching,
    /// Whether the entity is crawling.
    Crawling,
    /// Whether the entity's body rotation is blocked.
    BodyRotationBlocked,
    /// Whether the entity is rendered when invisible.
    RenderWhenInvisible,
    /// Whether the entity's body rotation is axis-aligned.
    BodyRotationAxisAligned,
    /// Whether the entity is collidable.
    Collidable,
    /// Whether the entity is air-controlled via WASD.
    WasdAirControlled,
    /// Whether only the server can authorize a dismount.
    DoesServerAuthOnlyDismount,
    /// Whether the body rotation always follows the head.
    BodyRotationAlwaysFollowsHead,
    /// Whether the entity can use vertical movement actions.
    CanUseVerticalMovementAction,
    /// Whether rotation is locked to the vehicle.
    RotationLockedToVehicle,
}

impl BedrockStatusFlag {
    #[expect(
        clippy::too_many_lines,
        reason = "1:1 mapping across every Bedrock actor status flag"
    )]
    const fn to_flag_index(self) -> u32 {
        match self {
            Self::OnFire => entity_data_flag::ON_FIRE,
            Self::Sneaking => entity_data_flag::SNEAKING,
            Self::Riding => entity_data_flag::RIDING,
            Self::Sprinting => entity_data_flag::SPRINTING,
            Self::UsingItem => entity_data_flag::USING_ITEM,
            Self::Invisible => entity_data_flag::INVISIBLE,
            Self::Tempted => entity_data_flag::TEMPTED,
            Self::InLove => entity_data_flag::IN_LOVE,
            Self::Saddled => entity_data_flag::SADDLED,
            Self::Powered => entity_data_flag::POWERED,
            Self::Ignited => entity_data_flag::IGNITED,
            Self::Baby => entity_data_flag::BABY,
            Self::Converting => entity_data_flag::CONVERTING,
            Self::Critical => entity_data_flag::CRITICAL,
            Self::ShowName => entity_data_flag::SHOW_NAME,
            Self::AlwaysShowName => entity_data_flag::ALWAYS_SHOW_NAME,
            Self::NoAi => entity_data_flag::NO_AI,
            Self::Silent => entity_data_flag::SILENT,
            Self::WallClimbing => entity_data_flag::WALL_CLIMBING,
            Self::Climb => entity_data_flag::CLIMB,
            Self::Swim => entity_data_flag::SWIM,
            Self::Fly => entity_data_flag::FLY,
            Self::Walk => entity_data_flag::WALK,
            Self::Resting => entity_data_flag::RESTING,
            Self::Sitting => entity_data_flag::SITTING,
            Self::Angry => entity_data_flag::ANGRY,
            Self::Interested => entity_data_flag::INTERESTED,
            Self::Charged => entity_data_flag::CHARGED,
            Self::Tamed => entity_data_flag::TAMED,
            Self::Orphaned => entity_data_flag::ORPHANED,
            Self::Leashed => entity_data_flag::LEASHED,
            Self::Sheared => entity_data_flag::SHEARED,
            Self::Gliding => entity_data_flag::GLIDING,
            Self::Elder => entity_data_flag::ELDER,
            Self::Moving => entity_data_flag::MOVING,
            Self::Breathing => entity_data_flag::BREATHING,
            Self::Chested => entity_data_flag::CHESTED,
            Self::Stackable => entity_data_flag::STACKABLE,
            Self::ShowBottom => entity_data_flag::SHOW_BOTTOM,
            Self::Standing => entity_data_flag::STANDING,
            Self::Shaking => entity_data_flag::SHAKING,
            Self::Idling => entity_data_flag::IDLING,
            Self::Casting => entity_data_flag::CASTING,
            Self::Charging => entity_data_flag::CHARGING,
            Self::KeyboardControlled => entity_data_flag::KEYBOARD_CONTROLLED,
            Self::PowerJump => entity_data_flag::POWER_JUMP,
            Self::Dash => entity_data_flag::DASH,
            Self::Lingering => entity_data_flag::LINGERING,
            Self::HasCollision => entity_data_flag::HAS_COLLISION,
            Self::HasGravity => entity_data_flag::HAS_GRAVITY,
            Self::FireImmune => entity_data_flag::FIRE_IMMUNE,
            Self::Dancing => entity_data_flag::DANCING,
            Self::Enchanted => entity_data_flag::ENCHANTED,
            Self::ReturnTrident => entity_data_flag::RETURN_TRIDENT,
            Self::ContainerPrivate => entity_data_flag::CONTAINER_PRIVATE,
            Self::Transforming => entity_data_flag::TRANSFORMING,
            Self::DamageNearbyMobs => entity_data_flag::DAMAGE_NEARBY_MOBS,
            Self::Swimming => entity_data_flag::SWIMMING,
            Self::Bribed => entity_data_flag::BRIBED,
            Self::Pregnant => entity_data_flag::PREGNANT,
            Self::LayingEgg => entity_data_flag::LAYING_EGG,
            Self::PassengerCanPick => entity_data_flag::PASSENGER_CAN_PICK,
            Self::TransitionSitting => entity_data_flag::TRANSITION_SITTING,
            Self::Eating => entity_data_flag::EATING,
            Self::LayingDown => entity_data_flag::LAYING_DOWN,
            Self::Sneezing => entity_data_flag::SNEEZING,
            Self::Trusting => entity_data_flag::TRUSTING,
            Self::Rolling => entity_data_flag::ROLLING,
            Self::Scared => entity_data_flag::SCARED,
            Self::InScaffolding => entity_data_flag::IN_SCAFFOLDING,
            Self::OverScaffolding => entity_data_flag::OVER_SCAFFOLDING,
            Self::DescendThroughBlock => entity_data_flag::DESCEND_THROUGH_BLOCK,
            Self::Blocking => entity_data_flag::BLOCKING,
            Self::TransitionBlocking => entity_data_flag::TRANSITION_BLOCKING,
            Self::BlockedUsingShield => entity_data_flag::BLOCKED_USING_SHIELD,
            Self::BlockedUsingDamagedShield => entity_data_flag::BLOCKED_USING_DAMAGED_SHIELD,
            Self::Sleeping => entity_data_flag::SLEEPING,
            Self::WantsToWake => entity_data_flag::WANTS_TO_WAKE,
            Self::TradeInterest => entity_data_flag::TRADE_INTEREST,
            Self::DoorBreaker => entity_data_flag::DOOR_BREAKER,
            Self::BreakingObstruction => entity_data_flag::BREAKING_OBSTRUCTION,
            Self::DoorOpener => entity_data_flag::DOOR_OPENER,
            Self::Captain => entity_data_flag::CAPTAIN,
            Self::Stunned => entity_data_flag::STUNNED,
            Self::Roaring => entity_data_flag::ROARING,
            Self::DelayedAttack => entity_data_flag::DELAYED_ATTACK,
            Self::AvoidingMobs => entity_data_flag::AVOIDING_MOBS,
            Self::AvoidingBlock => entity_data_flag::AVOIDING_BLOCK,
            Self::FacingTargetToRangeAttack => entity_data_flag::FACING_TARGET_TO_RANGE_ATTACK,
            Self::HiddenWhenInvisible => entity_data_flag::HIDDEN_WHEN_INVISIBLE,
            Self::InUi => entity_data_flag::IN_UI,
            Self::Stalking => entity_data_flag::STALKING,
            Self::Emoting => entity_data_flag::EMOTING,
            Self::Celebrating => entity_data_flag::CELEBRATING,
            Self::Admiring => entity_data_flag::ADMIRING,
            Self::CelebratingSpecial => entity_data_flag::CELEBRATING_SPECIAL,
            Self::OutOfControl => entity_data_flag::OUT_OF_CONTROL,
            Self::RamAttack => entity_data_flag::RAM_ATTACK,
            Self::PlayingDead => entity_data_flag::PLAYING_DEAD,
            Self::InAscendingBlock => entity_data_flag::IN_ASCENDING_BLOCK,
            Self::OverDescendingBlock => entity_data_flag::OVER_DESCENDING_BLOCK,
            Self::Croaking => entity_data_flag::CROAKING,
            Self::DigestMob => entity_data_flag::DIGEST_MOB,
            Self::JumpGoal => entity_data_flag::JUMP_GOAL,
            Self::Emerging => entity_data_flag::EMERGING,
            Self::Sniffing => entity_data_flag::SNIFFING,
            Self::Digging => entity_data_flag::DIGGING,
            Self::SonicBoom => entity_data_flag::SONIC_BOOM,
            Self::HasDashTimeout => entity_data_flag::HAS_DASH_TIMEOUT,
            Self::PushTowardsClosestSpace => entity_data_flag::PUSH_TOWARDS_CLOSEST_SPACE,
            Self::Scenting => entity_data_flag::SCENTING,
            Self::Rising => entity_data_flag::RISING,
            Self::FeelingHappy => entity_data_flag::FEELING_HAPPY,
            Self::Searching => entity_data_flag::SEARCHING,
            Self::Crawling => entity_data_flag::CRAWLING,
            Self::BodyRotationBlocked => entity_data_flag::BODY_ROTATION_BLOCKED,
            Self::RenderWhenInvisible => entity_data_flag::RENDER_WHEN_INVISIBLE,
            Self::BodyRotationAxisAligned => entity_data_flag::BODY_ROTATION_AXIS_ALIGNED,
            Self::Collidable => entity_data_flag::COLLIDABLE,
            Self::WasdAirControlled => entity_data_flag::WASD_AIR_CONTROLLED,
            Self::DoesServerAuthOnlyDismount => entity_data_flag::DOES_SERVER_AUTH_ONLY_DISMOUNT,
            Self::BodyRotationAlwaysFollowsHead => {
                entity_data_flag::BODY_ROTATION_ALWAYS_FOLLOWS_HEAD
            }
            Self::CanUseVerticalMovementAction => {
                entity_data_flag::CAN_USE_VERTICAL_MOVEMENT_ACTION
            }
            Self::RotationLockedToVehicle => entity_data_flag::ROTATION_LOCKED_TO_VEHICLE,
        }
    }
}

/// Represents a specific version of the Minecraft Java Edition protocol.
// WIT 0.2.1 predates 26.4.1. Plugins still register 26.4 for translation.
#[api(structural(V_26_4_1 = "v-26-4"))]
pub type JavaMinecraftVersion = pumpkin_util::version::JavaMinecraftVersion;

/// Represents a specific version of the Minecraft Bedrock Edition protocol.
// Keeps `v-1-26-30` for v0.2 ABI compatibility even though core dropped it.
#[api]
#[derive(Clone, Copy)]
#[expect(
    non_camel_case_types,
    reason = "Keep the numeric segments separate in the released WIT case names"
)]
pub enum BedrockMinecraftVersion {
    V_1_21,
    V_1_26_30,
    V_1_26_51,
    V_1_26_60,
    V_1_26_70,
    Unknown,
}

impl From<pumpkin_util::version::BedrockMinecraftVersion> for BedrockMinecraftVersion {
    fn from(value: pumpkin_util::version::BedrockMinecraftVersion) -> Self {
        match value {
            pumpkin_util::version::BedrockMinecraftVersion::V_1_21 => Self::V_1_21,
            pumpkin_util::version::BedrockMinecraftVersion::V_1_26_51 => Self::V_1_26_51,
            pumpkin_util::version::BedrockMinecraftVersion::V_1_26_60 => Self::V_1_26_60,
            pumpkin_util::version::BedrockMinecraftVersion::V_1_26_70 => Self::V_1_26_70,
            pumpkin_util::version::BedrockMinecraftVersion::Unknown => Self::Unknown,
        }
    }
}

/// Represents settings for a Java Edition player.
#[api]
pub struct JavaPlayerSettings {
    /// The player's preferred language (e.g., `"en_us"`).
    pub locale: String,
    /// The maximum distance at which chunks are rendered.
    pub view_distance: u8,
    /// The player's chat visibility settings.
    pub chat_mode: ChatMode,
    /// Whether chat colors are enabled.
    pub chat_colors: bool,
    /// The player's skin configuration options.
    pub skin_parts: SkinParts,
    /// The player's dominant hand (left or right).
    pub main_hand: Hand,
    /// Whether text filtering is enabled.
    pub text_filtering: bool,
    /// Whether the player wants to appear in the server list.
    pub server_listing: bool,
}

/// Command failure with the original localized component and, when available,
/// the command input and UTF-8 byte offset where parsing failed.
#[api(since = "0.3.0")]
pub struct CommandFailure {
    pub kind: String,
    pub message_json: String,
    pub input: Option<String>,
    pub cursor: Option<u32>,
}

impl From<CommandSyntaxError> for CommandFailure {
    fn from(error: CommandSyntaxError) -> Self {
        let kind = match error.error_type.text() {
            TemplateText::TranslationKey(key, _) | TemplateText::Literal(key) => key.to_owned(),
        };
        Self {
            kind,
            message_json: <&crate::text::Text>::from(&error.message).to_json(),
            cursor: error
                .context
                .as_ref()
                .and_then(|ctx| ctx.cursor.try_into().ok()),
            input: error.context.map(|ctx| ctx.input),
        }
    }
}

/// Why the server rejected a player message or slash command.
#[api(mirror = pumpkin_core::net::chat::PlayerChatError)]
#[derive(Clone, Copy, Debug)]
pub enum ChatError {
    /// The handle no longer refers to an online session.
    PlayerOffline,
    /// The message exceeds 256 UTF-16 code units.
    MessageTooLong,
    /// The message contains a character forbidden in chat.
    IllegalCharacters,
    /// The call would re-enter an active chat callback.
    RecursiveCall,
    /// A plugin cancelled the message or command before dispatch.
    Cancelled,
}

/// The chat visibility settings for a player.
#[api(mirror = pumpkin_core::entity::player::ChatMode)]
#[derive(Clone, Copy)]
pub enum ChatMode {
    /// Chat is fully enabled.
    Enabled,
    /// Only system messages and commands are shown.
    CommandsOnly,
    /// Chat is completely hidden.
    Hidden,
}

/// Represents the operating system of a Bedrock Edition client.
#[api]
#[derive(Clone, Copy)]
#[expect(
    non_camel_case_types,
    reason = "Keep the numeric segments separate in the released WIT case names"
)]
pub enum BedrockDeviceOs {
    Android,
    Ios,
    Osx,
    Amazon,
    GearVr,
    HoloLens,
    Windows_10,
    Win_32,
    Dedicated,
    TvOs,
    Playstation,
    Nintendo,
    Xbox,
    WindowsPhone,
    Linux,
    /// Fallback for unrecognized operating systems.
    Unknown,
}

impl From<i32> for BedrockDeviceOs {
    fn from(os: i32) -> Self {
        match os {
            1 => Self::Android,
            2 => Self::Ios,
            3 => Self::Osx,
            4 => Self::Amazon,
            5 => Self::GearVr,
            6 => Self::HoloLens,
            7 => Self::Windows_10,
            8 => Self::Win_32,
            9 => Self::Dedicated,
            10 => Self::TvOs,
            11 => Self::Playstation,
            12 => Self::Nintendo,
            13 => Self::Xbox,
            14 => Self::WindowsPhone,
            15 => Self::Linux,
            _ => Self::Unknown,
        }
    }
}

/// Represents the input mode used by a Bedrock Edition client.
#[api]
#[derive(Clone, Copy)]
pub enum BedrockInputMode {
    /// Unknown input mode.
    Unknown,
    /// Mouse and keyboard.
    Mouse,
    /// Touch screen.
    Touch,
    /// Game controller.
    GamePad,
    /// Motion-based controller.
    MotionController,
}

impl From<i32> for BedrockInputMode {
    fn from(mode: i32) -> Self {
        match mode {
            1 => Self::Mouse,
            2 => Self::Touch,
            3 => Self::GamePad,
            4 => Self::MotionController,
            _ => Self::Unknown,
        }
    }
}

/// Represents the UI profile used by a Bedrock Edition client.
#[api]
#[derive(Clone, Copy)]
pub enum BedrockUiProfile {
    /// Classic desktop UI.
    Classic,
    /// Pocket/Mobile optimized UI.
    Pocket,
    /// Unknown UI profile.
    Unknown,
}

impl From<i32> for BedrockUiProfile {
    fn from(profile: i32) -> Self {
        match profile {
            0 => Self::Classic,
            1 => Self::Pocket,
            _ => Self::Unknown,
        }
    }
}

/// Represents the graphics mode used by a Bedrock Edition client.
#[api]
#[derive(Clone, Copy)]
pub enum BedrockGraphicsMode {
    Simple,
    Fancy,
    RayTraced,
    Unknown,
}

impl From<i32> for BedrockGraphicsMode {
    fn from(mode: i32) -> Self {
        match mode {
            0 => Self::Simple,
            1 => Self::Fancy,
            2 => Self::RayTraced,
            _ => Self::Unknown,
        }
    }
}

/// Represents settings and client data for a Bedrock Edition player.
#[api]
pub struct BedrockPlayerSettings {
    /// The client's specific game version string.
    pub game_version: String,
    /// The operating system of the client device.
    pub device_os: BedrockDeviceOs,
    /// A unique identifier for the client device.
    pub device_id: String,
    /// The model name of the client device.
    pub device_model: String,
    /// The player's preferred language code (e.g., `"en_US"`).
    pub language_code: String,
    /// The input mode currently used by the player.
    pub current_input_mode: BedrockInputMode,
    /// The default input mode for the client device.
    pub default_input_mode: BedrockInputMode,
    /// The UI layout profile used by the client.
    pub ui_profile: BedrockUiProfile,
    /// The current GUI scale setting.
    pub gui_scale: i32,
    /// Whether the player is in Editor mode.
    pub is_editor_mode: bool,
    /// The maximum view distance the client supports.
    pub max_view_distance: i32,
    /// The memory tier of the client device (indicates performance level).
    pub memory_tier: i32,
    /// The graphics mode used by the client.
    pub graphics_mode: BedrockGraphicsMode,
    /// The player's unique `PlayFab` identifier.
    pub playfab_id: String,
    /// A random 64-bit ID generated by the client.
    pub client_random_id: i64,
    /// Platform-specific offline identifier.
    pub platform_offline_id: String,
    /// Platform-specific online identifier.
    pub platform_online_id: String,
    /// The unique ID of the player's current skin.
    pub skin_id: String,
    /// The model arm size (e.g., "wide" or "slim").
    pub arm_size: String,
    /// Whether the player is using a Character Creator (Persona) skin.
    pub is_persona_skin: bool,
    /// Whether the skin is a premium (paid) skin.
    pub is_premium_skin: bool,
    /// Whether the skin is from a trusted source.
    pub is_trusted_skin: bool,
}

/// Protocol-level disconnect reasons for Minecraft Bedrock Edition.
#[api(structural(NoWiFi = "no-wifi"))]
pub type BedrockDisconnectReason = pumpkin_core::net::DisconnectReason;

/// Policy for tearing down the player's network connection.
#[api]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SocketTeardownPolicy {
    /// Send the disconnect packet and gracefully close the connection.
    Graceful,
    /// Send the disconnect packet and close the socket immediately.
    ImmediateClose,
    /// Terminate the connection immediately without sending any disconnect packet.
    DropConnection,
}

/// Options for disconnecting a Java Edition player.
#[api]
pub struct JavaKickOptions {
    /// The formatted text component displayed on the Java disconnect screen.
    pub reason: TextComponent,
    /// Whether to log the kick in the server console (default: true).
    pub log_to_console: bool,
    /// How the connection is closed (default: graceful).
    pub teardown_policy: SocketTeardownPolicy,
}

/// Options for disconnecting a Bedrock Edition player.
#[api]
pub struct BedrockKickOptions {
    /// Protocol level disconnect code (default: kicked).
    pub reason: BedrockDisconnectReason,
    /// Message displayed on the Bedrock disconnect screen (default: "").
    pub message: String,
    /// Whether to suppress the disconnect message on the client screen (default: false).
    pub skip_message: bool,
    /// Filtered message string for safety/parental filters (default: "").
    pub filtered_message: String,
    /// Whether to log the kick in the server console (default: true).
    pub log_to_console: bool,
    /// How the connection is closed (default: graceful).
    pub teardown_policy: SocketTeardownPolicy,
}

/// Options for banning a player.
#[api]
pub struct BanPlayerOptions {
    /// Ban reason displayed to the player and stored in the ban list.
    pub reason: Option<TextComponent>,
    /// Source or authority responsible for the ban (default: "Plugin").
    pub source: Option<String>,
    /// Ban expiration in RFC-3339 format, if temporary.
    pub expires_at_utc: Option<String>,
    /// Ban duration in seconds from now, if temporary.
    pub duration_seconds: Option<u64>,
    /// Whether to immediately kick the player if currently online (default: true).
    pub kick_if_online: bool,
    /// Whether to log the ban action to the server console (default: true).
    pub log_to_console: bool,
}

/// Options for banning an IP address.
#[api]
pub struct BanIpOptions {
    /// Ban reason stored in the IP ban list.
    pub reason: Option<TextComponent>,
    /// Source or authority responsible for the ban (default: "Plugin").
    pub source: Option<String>,
    /// Ban expiration in RFC-3339 format, if temporary.
    pub expires_at_utc: Option<String>,
    /// Ban duration in seconds from now, if temporary.
    pub duration_seconds: Option<u64>,
    /// Whether to immediately kick all online players with this IP (default: true).
    pub kick_matching_players: bool,
    /// Whether to log the IP ban action to the server console (default: true).
    pub log_to_console: bool,
}

/// Represents a resource pack sent to a Java Edition player.
#[api]
pub struct JavaResourcePack {
    /// Unique identifier for the resource pack.
    pub id: Uuid,
    /// The URL to the resource pack file.
    pub url: String,
    /// The SHA1 hash (40-character hex string) of the pack.
    pub hash: String,
    /// Whether the player is forced to accept the pack.
    pub forced: bool,
    /// Optional prompt message displayed in the pack acceptance screen.
    pub prompt_message: Option<TextComponent>,
}

/// Represents an individual Bedrock Edition resource pack entry.
#[api]
pub struct BedrockResourcePackEntry {
    /// Unique identifier for the Bedrock pack.
    pub id: Uuid,
    /// Version string of the Bedrock pack (e.g., "1.0.0").
    pub version: String,
    /// Size of the pack in bytes.
    pub size: u64,
    /// Download URL for remote Bedrock packs.
    pub download_url: String,
    /// Optional encryption content key for encrypted packs.
    pub content_key: Option<String>,
    /// Optional sub-pack name inside the archive.
    pub sub_pack_name: Option<String>,
    /// Optional content identifier.
    pub content_id: Option<String>,
    /// Whether the pack contains client scripts.
    pub has_scripts: bool,
    /// Whether the pack is marked as an addon pack.
    pub addon_pack: bool,
    /// Whether Ray Tracing / RTX features are enabled for the pack.
    pub rtx_enabled: bool,
}

/// Represents the resource packs information payload sent to Bedrock clients.
#[api]
pub struct BedrockResourcePacksInfo {
    /// If true, players cannot join without accepting packs.
    pub required: bool,
    /// Whether the server offers addon packs.
    pub has_addon_packs: bool,
    /// Whether any of the packs contain client scripts.
    pub has_scripts: bool,
    /// Whether vibrant visuals should be forced disabled.
    pub is_vibrant_visuals_force_disabled: bool,
    /// World template ID, if any.
    pub world_template_id: Option<Uuid>,
    /// World template version, if any.
    pub world_template_version: Option<String>,
    /// List of resource packs to send to the player.
    pub packs: Vec<BedrockResourcePackEntry>,
}

#[must_use]
pub fn parse_ban_expiry(
    expires_at_utc: Option<&str>,
    duration_seconds: Option<u64>,
) -> Option<time::OffsetDateTime> {
    if let Some(dur) = duration_seconds {
        let seconds = i64::try_from(dur).unwrap_or(i64::MAX);
        return Some(time::OffsetDateTime::now_utc() + time::Duration::seconds(seconds));
    }
    if let Some(s) = expires_at_utc {
        if s.eq_ignore_ascii_case("forever") || s.is_empty() {
            return None;
        }
        if let Ok(parsed) =
            time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        {
            return Some(parsed);
        }
        if let Ok(parsed) = time::OffsetDateTime::parse(
            s,
            time::macros::format_description!(
                "[year]-[month]-[day] [hour]:[minute]:[second][offset_hour sign:mandatory]:[offset_minute]"
            ),
        ) {
            return Some(parsed);
        }
    }
    None
}

fn snapshot_stack(stack: CoreItemStack) -> Option<ItemStack> {
    (!stack.is_empty()).then(|| Arc::new(tokio::sync::Mutex::new(stack)))
}

async fn unpack_stack(stack: Option<ItemStack>) -> CoreItemStack {
    match stack {
        Some(stack) => stack.lock().await.clone(),
        None => CoreItemStack::EMPTY.clone(),
    }
}

fn open_ender_chest_sync_id(player: &CorePlayer) -> Option<u8> {
    let screen_handler_arc = lock_ignore_poison(&player.current_screen_handler).clone();
    let handler = lock_ignore_poison(&screen_handler_arc);
    handler
        .as_any()
        .downcast_ref::<GenericContainerScreenHandler>()
        .filter(|generic| generic.inventory.as_any().is::<EnderChestInventory>())
        .map(|_| handler.sync_id())
}

impl From<crate::java_dialogs::DialogInput> for ProtocolDialogInput {
    fn from(input: crate::java_dialogs::DialogInput) -> Self {
        use crate::java_dialogs::DialogInput;
        match input {
            DialogInput::Bool(b) => Self::Boolean {
                label: b.label,
                default_value: b.default_value,
            },
            DialogInput::Text(t) => Self::Text {
                label: t.label,
                placeholder: t.placeholder,
                default_value: t.default_value,
            },
            DialogInput::NumberRange(n) => Self::NumberRange {
                label: n.label,
                min: n.min_value,
                max: n.max_value,
                initial: n.initial_value,
                step: n.step,
                label_format: n.label_format,
            },
            DialogInput::SingleOption(s) => Self::SingleOption {
                label: s.label,
                options: s.options,
                initial_index: s.initial_index,
            },
        }
    }
}

impl From<Dialog> for ProtocolDialog {
    fn from(dialog: Dialog) -> Self {
        use crate::java_dialogs::{Action, AfterAction, DialogBody, DialogType, LinkLabel};

        let body = dialog
            .body
            .into_iter()
            .map(|entry| match entry {
                DialogBody::PlainMessage(contents) => ProtocolDialogBody::PlainMessage { contents },
                DialogBody::Item(_) => ProtocolDialogBody::Item { item: 0 },
            })
            .collect();

        let inputs = dialog
            .inputs
            .into_iter()
            .map(ProtocolDialogInput::from)
            .collect();

        let buttons = dialog
            .buttons
            .into_iter()
            .map(|button| ProtocolActionButton {
                text: button.text,
                tooltip: button.tooltip,
                width: button.width,
                action: match button.action {
                    Action::OpenUrl(url) => DialogAction::OpenUrl { url },
                    Action::CustomClick(custom) => DialogAction::Custom {
                        id: custom.id,
                        payload: custom.payload,
                    },
                },
            })
            .collect();

        let links = dialog
            .links
            .into_iter()
            .map(|link| {
                let label = match link.label {
                    LinkLabel::BuiltIn(kind) => Label::BuiltIn(kind.into()),
                    LinkLabel::Custom(text) => Label::TextComponent(Box::new(text)),
                };
                DialogLink {
                    label,
                    url: link.url,
                }
            })
            .collect();

        Self {
            r#type: match dialog.r#type {
                DialogType::Notice => "minecraft:notice".to_string(),
                DialogType::Confirmation => "minecraft:confirmation".to_string(),
                DialogType::MultiAction => "minecraft:multi_action".to_string(),
                DialogType::DialogList => "minecraft:dialog_list".to_string(),
                DialogType::ServerLinks => "minecraft:server_links".to_string(),
            },
            title: dialog.title,
            body,
            inputs,
            buttons,
            links,
            exit_action: None,
            after_action: dialog.after_action.map(|action| match action {
                AfterAction::Peek => "peek".to_string(),
                AfterAction::Pop => "pop".to_string(),
            }),
            can_close_with_escape: dialog.can_close_with_escape,
            external_title: dialog.external_title,
        }
    }
}

/// A handle to a player on the server.
#[repr(transparent)]
#[derive(RefCast)]
pub struct Player(pub Arc<CorePlayer>);

impl<'a> From<&'a Arc<CorePlayer>> for &'a Player {
    fn from(player: &'a Arc<CorePlayer>) -> Self {
        Player::ref_cast(player)
    }
}

#[api(resource, mapped)]
impl Player {
    /// Returns the player as an entity.
    #[must_use]
    pub fn as_entity(&self) -> Entity {
        self.0.clone()
    }

    /// Returns the player's unique UUID as a string.
    #[must_use]
    pub fn get_id(&self) -> Uuid {
        self.0.gameprofile.id.into()
    }

    /// Returns the player's username.
    #[must_use]
    pub fn get_name(&self) -> String {
        self.0.gameprofile.name.clone()
    }

    /// Returns the player's current position in the world.
    #[must_use]
    pub fn get_position(&self) -> Position {
        self.0.position().into()
    }

    /// Returns the player's current yaw (horizontal rotation).
    #[must_use]
    pub fn get_yaw(&self) -> f32 {
        self.0.get_entity().yaw.load()
    }

    /// Returns the player's current pitch (vertical rotation).
    #[must_use]
    pub fn get_pitch(&self) -> f32 {
        self.0.get_entity().pitch.load()
    }

    /// Returns the world the player is currently in.
    #[must_use]
    pub fn get_world(&self) -> World {
        self.0.world()
    }

    /// Returns the player's current game mode.
    #[must_use]
    pub fn get_gamemode(&self) -> GameMode {
        self.0.gamemode.load()
    }

    /// Changes the player's game mode. Returns true if successful.
    #[api(blocking)]
    #[must_use]
    pub fn set_gamemode(&self, mode: GameMode) -> bool {
        self.0.set_gamemode(mode)
    }

    /// Returns the player's locale (e.g., `"en_us"`).
    #[must_use]
    pub fn get_locale(&self) -> String {
        self.0.config.load().locale.clone()
    }

    /// Returns the player's current ping in milliseconds.
    #[must_use]
    pub fn get_ping(&self) -> u32 {
        self.0.ping.load(Ordering::Relaxed)
    }

    /// Returns the player's permission level (0-4).
    #[must_use]
    pub fn get_permission_level(&self) -> PermissionLevel {
        self.0.permission_lvl.load().into()
    }

    /// Sets the player's permission level.
    #[api(blocking)]
    pub fn set_permission_level(
        &self,
        ctx: &HostContext<'_>,
        level: PermissionLevel,
    ) -> HostResult<()> {
        let server = ctx.require_server()?;
        let command_dispatcher = server.command_dispatcher.load();
        self.0
            .set_permission_lvl(server, level.into(), &command_dispatcher);
        Ok(())
    }

    /// Grants or denies a specific permission node for the player.
    pub fn set_permission(
        &self,
        ctx: &HostContext<'_>,
        node: String,
        value: bool,
    ) -> HostResult<()> {
        ctx.require_server()?
            .permission_manager
            .set_permission(self.0.gameprofile.id, node, value);
        self.0.invalidate_recipe_permissions();
        Ok(())
    }

    /// Removes an explicitly set permission node from the player.
    pub fn unset_permission(&self, ctx: &HostContext<'_>, node: &str) -> HostResult<()> {
        ctx.require_server()?
            .permission_manager
            .unset_permission(&self.0.gameprofile.id, node);
        self.0.invalidate_recipe_permissions();
        Ok(())
    }

    /// Returns `Some(true)` if granted, `Some(false)` if denied, or `None` if not set.
    pub fn has_permission_set(
        &self,
        ctx: &HostContext<'_>,
        node: &str,
    ) -> HostResult<Option<bool>> {
        Ok(ctx
            .require_server()?
            .permission_manager
            .has_permission_set(&self.0.gameprofile.id, node))
    }

    /// Checks if the player has a specific permission node.
    #[api(blocking)]
    pub fn has_permission(&self, ctx: &HostContext<'_>, node: &str) -> HostResult<bool> {
        Ok(self.0.has_permission(ctx.require_server()?, node))
    }

    /// Returns the player's display name, which may include formatting.
    #[must_use]
    pub fn get_display_name(&self) -> TextComponent {
        self.0.get_display_name()
    }

    /// Sets the player's display name.
    pub fn set_display_name(&self, display_name: TextComponent) {
        self.0.set_display_name(Some(display_name));
    }

    /// Gets the player's custom tab list name.
    #[must_use]
    pub fn get_tab_list_name(&self) -> Option<TextComponent> {
        self.0.get_tab_list_name()
    }

    /// Sets the player's custom tab list name.
    pub fn set_tab_list_name(&self, name: Option<TextComponent>) {
        self.0.set_tab_list_name(name);
    }

    /// Executes a command as this player, checking permissions and returning true if parsed successfully.
    #[api(blocking)]
    pub fn perform_command(&self, ctx: &HostContext<'_>, command: &str) -> HostResult<bool> {
        Ok(self.try_perform_command(ctx, command)?.is_ok())
    }

    /// Executes with normal sender feedback. A successful result may be zero.
    /// Forked commands return the number of successful branches. Zero can mean
    /// no targets or all branches failed. The result does not identify failed targets.
    #[api(since = "0.3.0", blocking)]
    pub fn try_perform_command(
        &self,
        ctx: &HostContext<'_>,
        command: &str,
    ) -> HostResult<Result<i32, CommandFailure>> {
        let server = ctx.require_server()?;
        // Player input includes the chat slash, so /foo runs foo and //foo runs /foo.
        let command = command.strip_prefix('/').unwrap_or(command);
        let source = self.0.get_command_source(server);
        Ok(server
            .command_dispatcher
            .load()
            .try_handle_command(&source, command)
            .map_err(Into::into))
    }

    /// Resends the visible command tree after changing this player's permissions.
    #[api(since = "0.3.0", blocking)]
    pub fn refresh_commands(&self, ctx: &HostContext<'_>) -> HostResult<()> {
        let server = ctx.require_server()?;
        self.0
            .refresh_commands(server, &server.command_dispatcher.load());
        Ok(())
    }

    /// Makes the player send a chat message, or executes a command if it begins with '/'.
    #[api(blocking)]
    pub fn chat(&self, ctx: &HostContext<'_>, message: &str) -> HostResult<()> {
        if let Err(reason) = self.try_chat(ctx, message)? {
            tracing::debug!(plugin = ctx.name, ?reason, "Rejected plugin chat");
        }
        Ok(())
    }

    /// Like chat, but reports why a message or slash command was rejected.
    /// Success means accepted for dispatch. Delivery and command execution can still fail.
    /// An empty audience or cancellation for a single viewer still counts as success.
    #[api(blocking)]
    pub fn try_chat(
        &self,
        ctx: &HostContext<'_>,
        message: &str,
    ) -> HostResult<Result<(), ChatError>> {
        Ok(ctx
            .require_server()?
            .chat_as_player_blocking(&self.0, message)
            .map_err(Into::into))
    }

    /// Adds custom chat completions to this player's client.
    pub fn add_custom_chat_completions(&self, completions: &[String]) {
        let str_refs: Vec<&str> = completions.iter().map(String::as_str).collect();
        let packet = CCustomChatCompletions::new(VarInt(0), &str_refs);
        self.0.try_send_client_packet(&packet);
    }

    /// Removes custom chat completions from this player's client.
    pub fn remove_custom_chat_completions(&self, completions: &[String]) {
        let str_refs: Vec<&str> = completions.iter().map(String::as_str).collect();
        let packet = CCustomChatCompletions::new(VarInt(1), &str_refs);
        self.0.try_send_client_packet(&packet);
    }

    /// Overwrites all custom chat completions for this player's client.
    pub fn set_custom_chat_completions(&self, completions: &[String]) {
        let str_refs: Vec<&str> = completions.iter().map(String::as_str).collect();
        let packet = CCustomChatCompletions::new(VarInt(2), &str_refs);
        self.0.try_send_client_packet(&packet);
    }

    /// Sends a system message to the player's chat.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned text-component handle"
    )]
    pub fn send_system_message(&self, text: TextComponent, overlay: bool) {
        self.0.send_system_message_raw(&text, overlay);
    }

    /// Deletes a signed chat message from the player's chat window using its 256-byte signature.
    #[api(blocking)]
    pub fn delete_message_by_signature(&self, signature: &[u8]) {
        if let Some(client) = self.0.client.java() {
            let packet = CDeleteChat::from_signature(signature);
            client.try_send_packet(&packet);
        }
    }

    /// Deletes a signed chat message from the player's chat window using its signature cache ID.
    #[api(blocking)]
    pub fn delete_message_by_id(&self, signature_id: i32) {
        if let Some(client) = self.0.client.java() {
            let packet = CDeleteChat::from_cache_id(signature_id);
            client.try_send_packet(&packet);
        }
    }

    /// Sets the header and footer of the player's Tab list.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes owned text-component handles"
    )]
    pub fn set_tab_list_header_footer(&self, header: TextComponent, footer: TextComponent) {
        self.0.set_tab_list_header_footer(&header, &footer);
    }

    /// Sets the sorting order of the player in the Tab list.
    pub fn set_tab_list_order(&self, order: i32) {
        self.0.set_tab_list_order(order);
    }

    /// Sets the latency (ping) shown for the player in the Tab list.
    pub fn set_tab_list_latency(&self, latency: i32) {
        self.0.set_tab_list_latency(latency);
    }

    /// Sets whether the player is visible in the Tab list.
    pub fn set_tab_list_listed(&self, listed: bool) {
        self.0.set_tab_list_listed(listed);
    }

    /// Shows a large title on the player's screen.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned text-component handle"
    )]
    pub fn show_title(&self, text: TextComponent) {
        self.0.show_title(&text, &TitleMode::Title);
    }

    /// Shows a smaller subtitle on the player's screen.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned text-component handle"
    )]
    pub fn show_subtitle(&self, text: TextComponent) {
        self.0.show_title(&text, &TitleMode::SubTitle);
    }

    /// Shows a message in the action bar area.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned text-component handle"
    )]
    pub fn show_actionbar(&self, text: TextComponent) {
        self.0.show_title(&text, &TitleMode::ActionBar);
    }

    /// Sets the fade-in, stay, and fade-out times for titles.
    pub fn send_title_animation(&self, fade_in: i32, stay: i32, fade_out: i32) {
        self.0.send_title_animation(fade_in, stay, fade_out);
    }

    /// Sets the player's camera to view from the perspective of another entity.
    /// If `entity` is `none`, the camera is reset back to the player.
    pub fn set_camera(&self, entity: Option<Entity>) {
        match entity {
            Some(target) => self.0.set_camera_entity_id(target.get_entity().entity_id),
            None => self.0.reset_camera(),
        }
    }

    /// Sets the player's camera to view from the perspective of an entity with the given entity ID.
    /// If `entity-id` is the player's own entity ID, the camera is reset back to the player.
    pub fn set_camera_entity_id(&self, entity_id: u32) {
        self.0.set_camera_entity_id(entity_id as i32);
    }

    /// Gets the entity ID of the entity that the player's camera is currently attached to,
    /// or the player's own entity ID if the camera has not been overridden.
    #[must_use]
    pub fn get_camera_entity_id(&self) -> u32 {
        self.0.get_camera_entity_id() as u32
    }

    /// Resets the player's camera back to their own perspective.
    pub fn reset_camera(&self) {
        self.0.reset_camera();
    }

    /// Plays a sound effect for this player at their current location.
    pub fn play_sound(
        &self,
        sound: Sound,
        category: SoundCategory,
        volume: f32,
        pitch: f32,
    ) -> HostResult<(), String> {
        let sound_data = sound?;
        let pos = self.0.position();
        self.0.play_sound(
            sound_data as u16,
            category,
            &pos,
            volume,
            pitch,
            rand::random::<i64>(),
        );
        Ok(())
    }

    /// Plays a sound effect for this player at a specific location.
    pub fn play_sound_at(
        &self,
        pos: Position,
        sound: Sound,
        category: SoundCategory,
        volume: f32,
        pitch: f32,
    ) -> HostResult<(), String> {
        let sound_data = sound?;
        self.0.play_sound(
            sound_data as u16,
            category,
            &pos.into(),
            volume,
            pitch,
            rand::random::<i64>(),
        );
        Ok(())
    }

    /// Stops a sound effect from playing for this player.
    pub fn stop_sound(
        &self,
        sound: Option<Sound>,
        category: Option<SoundCategory>,
    ) -> HostResult<(), String> {
        let sound_rl = sound.transpose()?.map(|s| s.to_name().into());
        self.0.stop_sound(sound_rl, category);
        Ok(())
    }

    /// Plays a custom resource pack sound identifier for this player at their current location.
    pub fn play_custom_sound(
        &self,
        sound_name: &str,
        category: SoundCategory,
        volume: f32,
        pitch: f32,
    ) {
        let pos = self.0.position();
        self.0
            .play_custom_sound(sound_name, category, &pos, volume, pitch);
    }

    /// Plays a custom resource pack sound identifier for this player at a specific location.
    pub fn play_custom_sound_at(
        &self,
        pos: Position,
        sound_name: &str,
        category: SoundCategory,
        volume: f32,
        pitch: f32,
    ) {
        self.0
            .play_custom_sound(sound_name, category, &pos.into(), volume, pitch);
    }

    /// Stops a custom sound identifier from playing for this player.
    pub fn stop_custom_sound(&self, sound_name: Option<String>, category: Option<SoundCategory>) {
        self.0.stop_sound(sound_name, category);
    }

    /// Stops all sounds currently playing for this player across all categories.
    pub fn stop_all_sounds(&self) {
        self.0.stop_sound(None, None);
    }

    /// Spawns particles visible only to this player.
    pub fn spawn_particles(
        &self,
        particle: Particle,
        pos: Position,
        count: u32,
        offset: Position,
        max_speed: f32,
    ) -> HostResult<(), String> {
        let particle_data = particle?;
        self.0.spawn_particles(
            particle_data,
            pos.into(),
            count,
            Vector3::from(offset).to_f32_lossy(),
            max_speed,
        );
        Ok(())
    }

    /// Sends a temporary fake block change to the player's client without modifying the server world.
    pub fn send_block_change(&self, pos: BlockPos, block_id: u16) {
        self.0.send_block_change(pos.into(), block_id);
    }

    /// Resets a temporary fake block change by resending the actual world block at that position.
    pub fn reset_block_change(&self, pos: BlockPos) {
        self.0.reset_block_change(pos.into());
    }

    /// Sends a hurt / damage-tilt animation to the player's client (causes screen shake in the given yaw direction).
    pub fn send_hurt_animation(&self, yaw: f32) {
        self.0.send_hurt_animation(yaw);
    }

    /// Sends a visual block break stage (0.0 to 1.0) to this player's client.
    /// Values outside 0.0..1.0 clear the block break overlay.
    pub fn send_block_damage(&self, pos: BlockPos, progress: f32) {
        let stage = if (0.0..=1.0).contains(&progress) {
            (progress * 10.0).floor().clamp(0.0, 9.0) as i8
        } else {
            -1
        };
        let packet = CSetBlockDestroyStage::new(self.0.entity_id().into(), pos.into(), stage);
        self.0.try_send_client_packet(&packet);
    }

    /// Sends a fake equipment change packet to this player for the specified entity.
    pub async fn send_equipment_change(
        &self,
        entity_id: u32,
        slot: EquipmentSlot,
        item: Option<ItemStack>,
    ) {
        let stack = unpack_stack(item).await;
        let slot: InternalEquipmentSlot = slot.into();
        let equipment = vec![(slot.discriminant(), ItemStackSerializer::from(stack))];
        let packet = CSetEquipment::new(VarInt(entity_id as i32), equipment);
        self.0.try_send_client_packet(&packet);
    }

    /// Forces the player's camera to look at the specified target position.
    pub fn look_at(&self, target: Position) {
        let packet = CPlayerLookAt::at_position(VarInt(1), target.0, target.1, target.2);
        self.0.try_send_client_packet(&packet);
    }

    /// Opens a written book interface for the player from the specified hand.
    pub fn open_book(&self, hand: Hand) {
        self.0.open_book(hand);
    }

    /// Forces the sign text editor to open for the player at the specified sign block position.
    pub fn open_sign_editor(&self, pos: BlockPos, is_front_text: bool) {
        self.0.open_sign_editor(pos.into(), is_front_text);
    }

    /// Broadcasts an arm-swing animation for this player's specified hand.
    #[api(blocking)]
    pub fn swing_hand(&self, hand: Hand) {
        self.0.swing_hand(hand, true);
    }

    /// Sets the player's velocity / motion vector.
    pub fn set_velocity(&self, velocity: Position) {
        self.0.set_velocity(velocity.into());
    }

    /// Applies directional knockback impulse to the player.
    pub fn apply_knockback(&self, strength: f64, x: f64, z: f64) {
        self.0.apply_knockback(strength, x, z);
    }

    /// Returns whether the player is currently sneaking.
    #[must_use]
    pub fn is_sneaking(&self) -> bool {
        self.0.living_entity.entity.is_sneaking()
    }

    /// Sets whether the player is sneaking.
    pub fn set_sneaking(&self, sneaking: bool) {
        self.0.living_entity.entity.set_sneaking(sneaking);
    }

    /// Returns whether the player is currently sprinting.
    #[must_use]
    pub fn is_sprinting(&self) -> bool {
        self.0.living_entity.entity.is_sprinting()
    }

    /// Sets whether the player is sprinting.
    pub fn set_sprinting(&self, sprinting: bool) {
        self.0.set_sprinting(sprinting);
    }

    /// Returns whether the player is currently on the ground.
    #[must_use]
    pub fn is_on_ground(&self) -> bool {
        self.0
            .living_entity
            .entity
            .on_ground
            .load(Ordering::Relaxed)
    }

    /// Returns whether the player is currently sleeping in a bed.
    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.0.is_sleeping()
    }

    /// Returns whether this player is ignored when calculating the percentage of sleeping players needed to skip the night.
    #[must_use]
    pub fn is_sleeping_ignored(&self) -> bool {
        self.0.sleeping_ignored.load(Ordering::Relaxed)
    }

    /// Sets whether this player is ignored when calculating the percentage of sleeping players needed to skip the night.
    pub fn set_sleeping_ignored(&self, ignored: bool) {
        self.0.sleeping_ignored.store(ignored, Ordering::Relaxed);
        self.0.world().update_sleeping_player_list();
    }

    /// Sets whether the player's movement is locked (frozen in place) for cutscenes and NPC dialogues.
    pub fn set_movement_locked(&self, locked: bool) {
        self.0.set_movement_locked(locked);
    }

    /// Returns whether the player's movement is currently locked.
    #[must_use]
    pub fn is_movement_locked(&self) -> bool {
        self.0.is_movement_locked()
    }

    /// Sets the number of freeze ticks on the player (controlling the powdered snow / frostbite screen vignette).
    pub fn set_freeze_ticks(&self, ticks: i32) {
        self.0.set_freeze_ticks(ticks);
    }

    /// Returns the current number of freeze ticks on the player.
    #[must_use]
    pub fn get_freeze_ticks(&self) -> i32 {
        self.0.get_freeze_ticks()
    }

    /// Sends custom server links to the player (displayed in the client Esc pause menu in 1.21+).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "Server links can contain owned text handles in the v0.2 WIT list"
    )]
    pub fn set_server_links(&self, links: Vec<ServerLink>) {
        let protocol_links: Vec<ProtocolLink<'_>> = links.iter().map(Into::into).collect();
        self.0.set_server_links(&protocol_links);
    }

    /// Teleports the player to a position in a world.
    #[api(blocking)]
    pub fn teleport(&self, position: Position, yaw: Option<f32>, pitch: Option<f32>, world: World) {
        self.0
            .teleport_with_cause(position.into(), yaw, pitch, world, TeleportCause::Plugin);
    }

    /// Teleports the player to another world at a specific position.
    pub async fn teleport_world(
        &self,
        world_ref: World,
        position: Position,
        yaw: Option<f32>,
        pitch: Option<f32>,
    ) {
        let level_info = world_ref.level_info.load();
        let yaw = yaw.unwrap_or(level_info.spawn_yaw);
        let pitch = pitch.unwrap_or(level_info.spawn_pitch);
        drop(level_info);

        Box::pin(self.0.teleport_world_with_cause(
            world_ref,
            position.into(),
            Some(yaw),
            Some(pitch),
            TeleportCause::Plugin,
        ))
        .await;
    }

    /// Forces the player to respawn.
    pub async fn respawn(&self) {
        Box::pin(self.0.respawn()).await;
    }

    /// Opens a GUI for the player.
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned gui handle"
    )]
    pub fn open_gui(&self, gui_ref: Gui) {
        self.try_open_gui(&gui_ref);
    }

    /// Opens a shared GUI and returns this player's view unless opening was cancelled.
    #[api(blocking, since = "0.3.0")]
    pub fn try_open_gui(&self, gui_ref: &Gui) -> Option<InventoryView> {
        if self.0.client.closed() {
            return None;
        }
        self.0.increment_screen_handler_sync_id();
        let sync_id = self.0.screen_handler_sync_id.load(Ordering::Relaxed);
        let (handler, title) = {
            let mut gui = gui_ref.inner.blocking_lock();
            (
                gui.create_view(sync_id, Arc::downgrade(&self.0), self.0.inventory())?,
                gui.title.clone(),
            )
        };
        InventoryView::open(&self.0, &handler, &title).ok()
    }

    /// Opens a functional vanilla workstation screen without placing a world block.
    #[api(blocking, since = "0.3.0")]
    #[expect(clippy::too_many_lines)]
    pub fn open_workstation(
        &self,
        station: Workstation,
        title: Option<TextComponent>,
    ) -> Result<InventoryView, ViewError> {
        use pumpkin_data::translation;
        use pumpkin_inventory::{
            SimpleInventory, anvil::AnvilScreenHandler,
            cartography_table_screen_handler::CartographyTableScreenHandler,
            crafting::crafting_screen_handler::CraftingTableScreenHandler,
            grindstone_screen_handler::GrindstoneScreenHandler,
            loom_screen_handler::LoomScreenHandler, screen_handler::SharedScreenHandler,
            smithing_table_screen_handler::SmithingTableScreenHandler,
            stonecutter_screen_handler::StonecutterScreenHandler,
        };

        if self.0.client.closed() {
            return Err(ViewError::Closed);
        }
        let server = self
            .0
            .world()
            .server
            .upgrade()
            .ok_or(ViewError::Unsupported)?;
        self.0.increment_screen_handler_sync_id();
        let sync_id = self.0.screen_handler_sync_id.load(Ordering::Relaxed);

        let recipe_provider =
            pumpkin_core::server::recipe::PlayerRecipeProvider::for_player(&server, &self.0);
        let (handler, default_title, virtual_block): (
            SharedScreenHandler,
            TextComponent,
            &'static pumpkin_data::Block,
        ) = match station {
            Workstation::Crafting => (
                Arc::new(Mutex::new(CraftingTableScreenHandler::new(
                    sync_id,
                    &self.0.inventory,
                    Some(recipe_provider),
                ))),
                pumpkin_macros::translate_cross!(
                    translation::java::CONTAINER_CRAFTING,
                    translation::bedrock::CONTAINER_CRAFTING
                ),
                &pumpkin_data::Block::CRAFTING_TABLE,
            ),
            Workstation::Stonecutter => (
                Arc::new(Mutex::new(StonecutterScreenHandler::new(
                    sync_id,
                    &self.0.inventory,
                    Some(recipe_provider),
                ))),
                pumpkin_macros::translate_cross!(
                    translation::java::CONTAINER_STONECUTTER,
                    translation::bedrock::CONTAINER_STONECUTTER
                ),
                &pumpkin_data::Block::STONECUTTER,
            ),
            Workstation::Grindstone => (
                Arc::new(Mutex::new(GrindstoneScreenHandler::new(
                    sync_id,
                    &self.0.inventory,
                    Arc::new(SimpleInventory::new(3)),
                ))),
                pumpkin_macros::translate_cross!(
                    translation::java::CONTAINER_GRINDSTONE_TITLE,
                    translation::bedrock::TILE_GRINDSTONE_NAME
                ),
                &pumpkin_data::Block::GRINDSTONE,
            ),
            Workstation::Smithing => (
                Arc::new(Mutex::new(SmithingTableScreenHandler::new(
                    sync_id,
                    &self.0.inventory,
                    Some(recipe_provider),
                ))),
                pumpkin_macros::translate_cross!(
                    translation::java::CONTAINER_UPGRADE,
                    translation::bedrock::TILE_SMITHING_TABLE_NAME
                ),
                &pumpkin_data::Block::SMITHING_TABLE,
            ),
            Workstation::Loom => (
                Arc::new(Mutex::new(LoomScreenHandler::new(
                    sync_id,
                    &self.0.inventory,
                ))),
                pumpkin_macros::translate_cross!(
                    translation::java::CONTAINER_LOOM,
                    translation::bedrock::TILE_LOOM_NAME
                ),
                &pumpkin_data::Block::LOOM,
            ),
            Workstation::Cartography => (
                Arc::new(Mutex::new(CartographyTableScreenHandler::new(
                    sync_id,
                    &self.0.inventory,
                ))),
                pumpkin_macros::translate_cross!(
                    translation::java::CONTAINER_CARTOGRAPHY_TABLE,
                    translation::bedrock::TILE_CARTOGRAPHY_TABLE_NAME
                ),
                &pumpkin_data::Block::CARTOGRAPHY_TABLE,
            ),
            Workstation::Anvil => (
                Arc::new(Mutex::new(AnvilScreenHandler::new(
                    sync_id,
                    &self.0.inventory,
                    Arc::new(SimpleInventory::new(3)),
                ))),
                pumpkin_macros::translate_cross!(
                    translation::java::CONTAINER_REPAIR,
                    translation::bedrock::CONTAINER_REPAIR
                ),
                &pumpkin_data::Block::ANVIL,
            ),
        };

        let display_title = title.unwrap_or(default_title);
        InventoryView::open_virtual_workstation_checked(
            &self.0,
            &handler,
            &display_title,
            virtual_block,
        )
    }

    /// Opens a virtual merchant trade screen with custom offers and no backing villager entity.
    #[expect(clippy::too_many_lines)]
    #[api(blocking, since = "0.3.0")]
    pub fn open_merchant(
        &self,
        title: &TextComponent,
        offers: Vec<MerchantOffer>,
        level: u32,
        experience: u32,
        show_progress: bool,
        can_restock: bool,
    ) -> Result<InventoryView, ViewError> {
        use pumpkin_inventory::{
            SimpleInventory, merchant::merchant_screen_handler::MerchantScreenHandler,
            screen_handler::SharedScreenHandler,
        };
        use pumpkin_protocol::java::client::play::{
            CMerchantOffers, MerchantOffer as ProtocolMerchantOffer,
        };

        const MAX_MERCHANT_OFFERS: usize = 64;

        if self.0.client.closed() {
            return Err(ViewError::Closed);
        }

        if matches!(self.0.client.as_ref(), ClientPlatform::Bedrock(_)) {
            return Err(ViewError::Unsupported);
        }

        if offers.len() > MAX_MERCHANT_OFFERS {
            return Err(ViewError::Unsupported);
        }

        let mut protocol_offers = Vec::with_capacity(offers.len());
        for offer in offers {
            if !offer.price_multiplier.is_finite() {
                return Err(ViewError::Unsupported);
            }
            let cost_a = offer.cost_a.blocking_lock().clone();
            let output = offer.output.blocking_lock().clone();
            if cost_a.is_empty() || output.is_empty() {
                return Err(ViewError::Unsupported);
            }
            let cost_b = offer
                .cost_b
                .map(|stack| stack.blocking_lock().clone())
                .filter(|stack| !stack.is_empty())
                .map(ItemStackSerializer::from);
            protocol_offers.push(ProtocolMerchantOffer {
                base_cost_a: ItemStackSerializer::from(cost_a),
                output: ItemStackSerializer::from(output),
                cost_b,
                reward_exp: offer.reward_exp,
                uses: i32::try_from(offer.uses).unwrap_or(i32::MAX),
                max_uses: i32::try_from(offer.max_uses).unwrap_or(i32::MAX),
                xp: i32::try_from(offer.xp).unwrap_or(i32::MAX),
                special_price: offer.special_price_diff,
                price_multiplier: offer.price_multiplier,
                demand: offer.demand,
            });
        }

        self.0.increment_screen_handler_sync_id();
        let sync_id = self.0.screen_handler_sync_id.load(Ordering::Relaxed);
        let level_i32 = i32::try_from(level).unwrap_or(i32::MAX);
        let exp_i32 = i32::try_from(experience).unwrap_or(i32::MAX);

        let merchant_state = Arc::new(Mutex::new((protocol_offers.clone(), exp_i32)));
        let mut handler = MerchantScreenHandler::new(
            sync_id,
            &self.0.inventory,
            Arc::new(SimpleInventory::new(3)),
            protocol_offers.clone(),
        );
        let view_id = handler.get_behaviour().view_id;

        let state_for_trade = merchant_state;
        let player_weak = Arc::downgrade(&self.0);
        handler.on_trade = Some(Box::new(move |offer_index| {
            let (snapshot, reward_exp) = {
                let mut state = lock_ignore_poison(&state_for_trade);
                let (offer_xp, reward_exp) = {
                    let Some(offer) = state.0.get_mut(offer_index) else {
                        return;
                    };
                    offer.uses = offer.uses.saturating_add(1);
                    (offer.xp, offer.reward_exp)
                };
                state.1 = state.1.saturating_add(offer_xp);
                ((state.0.clone(), state.1), reward_exp)
            };
            if let Some(player) = player_weak.upgrade() {
                if reward_exp {
                    let xp = rand::RngExt::random_range(&mut rand::rng(), 3u32..=6u32);
                    pumpkin_core::entity::experience_orb::ExperienceOrbEntity::spawn(
                        &player.world(),
                        player.position().add_raw(0.0, 0.5, 0.0),
                        xp,
                    );
                }
                if player.active_view_id() == view_id
                    && let ClientPlatform::Java(java_client) = player.client.as_ref()
                {
                    let packet = CMerchantOffers::new(
                        VarInt(i32::from(sync_id)),
                        snapshot.0,
                        VarInt(level_i32),
                        VarInt(snapshot.1),
                        show_progress,
                        can_restock,
                    );
                    if let Ok(data) = java_client.serialize_packet(&packet) {
                        java_client.try_enqueue_packet(data);
                    }
                }
            }
        }));

        let shared: SharedScreenHandler = Arc::new(Mutex::new(handler));
        let view = InventoryView::open_checked(&self.0, &shared, title)?;

        if self.0.active_view_id() == view_id
            && !self.0.client.closed()
            && let ClientPlatform::Java(java_client) = self.0.client.as_ref()
        {
            let initial_packet = CMerchantOffers::new(
                VarInt(i32::from(sync_id)),
                protocol_offers,
                VarInt(level_i32),
                VarInt(exp_i32),
                show_progress,
                can_restock,
            );
            if let Ok(data) = java_client.serialize_packet(&initial_packet) {
                java_client.try_enqueue_packet(data);
            }
        }
        Ok(view)
    }

    /// Returns the current container or personal inventory view.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn inventory_view(&self) -> Option<InventoryView> {
        InventoryView::current(&self.0)
    }

    /// Unlocks a single recipe in this player's recipe book.
    ///
    /// Returns `true` if the recipe exists, was not already discovered, and was not cancelled
    /// by a `PlayerRecipeDiscoverEvent` listener.
    #[api(blocking, since = "0.3.0")]
    #[must_use]
    pub fn discover_recipe(&self, id: &str) -> bool {
        let Some(server) = self.0.world().server.upgrade() else {
            return false;
        };
        self.0.discover_recipe(&server, id)
    }

    /// Unlocks multiple recipes in this player's recipe book in a single batched packet.
    ///
    /// Returns the number of recipes newly discovered.
    #[api(blocking, since = "0.3.0")]
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "blocking WIT method moves owned list into spawn_blocking"
    )]
    pub fn discover_recipes(&self, ids: Vec<String>) -> u32 {
        let Some(server) = self.0.world().server.upgrade() else {
            return 0;
        };
        self.0.discover_recipes(&server, &ids)
    }

    /// Removes a recipe from this player's discovered recipe book.
    ///
    /// Returns `true` if the recipe was previously discovered.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn undiscover_recipe(&self, id: &str) -> bool {
        let Some(server) = self.0.world().server.upgrade() else {
            return false;
        };
        self.0.undiscover_recipe(&server, id)
    }

    /// Removes multiple recipes from this player's discovered recipe book in a single batched packet.
    ///
    /// Returns the number of recipes removed.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn undiscover_recipes(&self, ids: &[String]) -> u32 {
        let Some(server) = self.0.world().server.upgrade() else {
            return 0;
        };
        self.0.undiscover_recipes(&server, ids)
    }

    /// Returns whether this player has discovered the given recipe ID.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn has_discovered_recipe(&self, id: &str) -> bool {
        self.0.has_discovered_recipe(id)
    }

    /// Returns all recipe IDs discovered by this player in sorted order.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn get_discovered_recipes(&self) -> Vec<String> {
        self.0.get_discovered_recipes()
    }

    /// Closes the player's currently open container or GUI screen.
    #[api(blocking)]
    pub fn close_inventory(&self) {
        self.0.close_handled_screen();
    }

    /// Returns whether the player currently has an external container or GUI screen open.
    #[must_use]
    pub fn has_open_inventory(&self) -> bool {
        let current = lock_ignore_poison(&self.0.current_screen_handler).clone();
        let player_screen_handler: Arc<Mutex<dyn ScreenHandler>> =
            self.0.player_screen_handler.clone();
        !Arc::ptr_eq(&current, &player_screen_handler)
    }

    /// Drops the item currently held in the player's main hand into the world.
    /// If `drop-all` is true, drops the entire stack; otherwise drops a single item.
    #[api(blocking)]
    pub fn drop_held_item(&self, drop_all: bool) {
        self.0.drop_held_item(drop_all);
    }

    /// Drops the specified item stack from the player's eye position into the world.
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned item-stack handle"
    )]
    pub fn drop_item(&self, item: ItemStack) {
        let stack = item.blocking_lock().clone();
        if !stack.is_empty() {
            self.0.drop_item(stack);
        }
    }

    /// Bans the player with the specified options.
    #[api(blocking)]
    pub fn ban(&self, ctx: &HostContext<'_>, options: BanPlayerOptions) -> HostResult<()> {
        let server = ctx.require_server()?;
        let expires = parse_ban_expiry(options.expires_at_utc.as_deref(), options.duration_seconds);
        self.0.ban_explicit(
            server,
            options.reason,
            options.source,
            expires,
            options.kick_if_online,
            options.log_to_console,
        );
        Ok(())
    }

    /// Bans the player's IP address with the specified options.
    #[api(blocking)]
    pub fn ban_ip(&self, ctx: &HostContext<'_>, options: BanIpOptions) -> HostResult<()> {
        let server = ctx.require_server()?;
        let expires = parse_ban_expiry(options.expires_at_utc.as_deref(), options.duration_seconds);
        self.0.ban_ip_explicit(
            server,
            options.reason,
            options.source,
            expires,
            options.kick_matching_players,
            options.log_to_console,
        );
        Ok(())
    }

    /// Requests a server transfer and returns whether the transfer packet was queued.
    /// The result does not indicate whether the client reached its destination.
    #[api(blocking)]
    #[must_use]
    pub fn transfer(&self, host: &str, port: u16) -> bool {
        self.0.transfer(host, port).is_some()
    }

    /// Gives a status effect to the player.
    #[api(blocking)]
    pub fn add_effect(&self, effect: StatusEffectInstance) {
        let effect = Effect {
            effect_type: effect.effect_type.effect(),
            duration: effect.duration as i32,
            amplifier: effect.amplifier,
            ambient: effect.ambient,
            show_particles: effect.show_particles,
            show_icon: effect.show_icon,
            blend: false,
        };
        self.0.add_effect(effect);
    }

    /// Removes a status effect from the player.
    pub fn remove_effect(&self, effect: StatusEffectType) {
        self.0.remove_effect(effect.effect());
    }

    /// Clears all active status effects from the player.
    pub fn clear_effects(&self) {
        self.0.remove_all_effects();
    }

    /// Checks if a status effect is currently applied to the player.
    #[must_use]
    pub fn has_effect(&self, effect: StatusEffectType) -> bool {
        self.0.has_effect(effect.effect())
    }

    /// Returns the status effect instance applied to the player, if any.
    #[must_use]
    pub fn get_effect(&self, effect: StatusEffectType) -> Option<StatusEffectInstance> {
        let active = self.0.get_effect(effect.effect())?;
        StatusEffectInstance::try_from(&active).ok()
    }

    /// Returns all status effects currently applied to the player.
    #[must_use]
    pub fn get_active_effects(&self) -> Vec<StatusEffectInstance> {
        self.0
            .get_active_effects()
            .iter()
            .filter_map(|effect| StatusEffectInstance::try_from(effect).ok())
            .collect()
    }

    /// Returns all active post-processing shader effects on this player.
    #[must_use]
    pub fn get_post_effects(&self) -> Vec<String> {
        self.0.get_post_effects()
    }

    /// Checks if this player currently has the specified post-processing shader effect.
    #[must_use]
    pub fn has_post_effect(&self, effect: &str) -> bool {
        self.0.has_post_effect(effect)
    }

    /// Adds a post-processing shader effect to this player and syncs it to the client. Returns true if added.
    #[api(blocking)]
    #[must_use]
    pub fn add_post_effect(&self, effect: String) -> bool {
        self.0.add_post_effect(effect)
    }

    /// Removes a post-processing shader effect from this player and syncs it to the client. Returns true if removed.
    #[api(blocking)]
    #[must_use]
    pub fn remove_post_effect(&self, effect: &str) -> bool {
        self.0.remove_post_effect(effect)
    }

    /// Clears all post-processing shader effects from this player. Returns the number of cleared effects.
    #[api(blocking)]
    #[must_use]
    pub fn clear_post_effects(&self) -> u32 {
        self.0.clear_post_effects() as u32
    }

    /// Resends the current post-processing shader effects to the client.
    #[api(blocking)]
    pub fn send_post_effects(&self) {
        self.0.send_post_effects();
    }

    /// Heals the player by a specified amount.
    #[api(blocking)]
    pub fn heal(&self, amount: f32) {
        self.0.heal(amount);
    }

    /// Deals damage to the player by a specified amount with a damage type.
    #[api(blocking)]
    pub fn damage(&self, amount: f32, damage_type: DamageType) {
        self.0.damage(&*self.0, amount, damage_type);
    }

    /// Kills the player instantly.
    #[api(blocking)]
    pub fn kill(&self) {
        self.0.kill();
    }

    /// Gets the value of a statistic for this player in the given category and ID.
    #[must_use]
    pub fn get_statistic(&self, category: StatisticCategory, stat_id: i32) -> i32 {
        self.0.get_stat(category, stat_id)
    }

    /// Sets the value of a statistic for this player in the given category and ID.
    pub fn set_statistic(&self, category: StatisticCategory, stat_id: i32, value: i32) {
        self.0.set_stat(category, stat_id, value);
    }

    /// Increments the value of a statistic for this player in the given category and ID.
    pub fn increment_statistic(&self, category: StatisticCategory, stat_id: i32, amount: i32) {
        self.0.increment_stat(category, stat_id, amount);
    }

    /// Gets the value of a custom statistic for this player.
    #[must_use]
    pub fn get_custom_statistic(&self, stat: CustomStatistic) -> i32 {
        self.0.get_custom_stat(stat)
    }

    /// Sets the value of a custom statistic for this player.
    pub fn set_custom_statistic(&self, stat: CustomStatistic, value: i32) {
        self.0.set_custom_stat(stat, value);
    }

    /// Increments the value of a custom statistic for this player.
    pub fn increment_custom_statistic(&self, stat: CustomStatistic, amount: i32) {
        self.0.increment_custom_stat(stat, amount);
    }

    /// Sends the player's updated statistics packet to the client.
    pub fn send_stats(&self) {
        self.0.send_stats();
    }

    /// Gets the team name that this player belongs to on their active scoreboard, if any.
    #[must_use]
    pub fn get_team(&self) -> Option<String> {
        self.0.get_team().map(|t| t.name)
    }

    /// Starts an item cooldown for a specific item group name.
    pub fn start_cooldown(&self, group: String, duration_ticks: i32) {
        self.0.start_cooldown(group, duration_ticks);
    }

    /// Returns the cooldown progress (0.0 to 1.0) for a specific item group.
    #[must_use]
    pub fn get_cooldown(&self, group: &str) -> f32 {
        self.0.get_cooldown(group)
    }

    /// Checks if a specific item group is currently on cooldown.
    #[must_use]
    pub fn is_on_cooldown(&self, group: &str) -> bool {
        self.0.is_on_cooldown(group)
    }

    /// Sets whether the player is allowed to fly.
    pub fn set_allow_flight(&self, allowed: bool) {
        self.0.set_allow_flight(allowed);
    }

    /// Sets the player's flying speed.
    pub fn set_fly_speed(&self, speed: f32) {
        self.0.set_fly_speed(speed);
    }

    /// Sets the player's walking speed.
    pub fn set_walk_speed(&self, speed: f32) {
        self.0.set_walk_speed(speed);
    }

    /// Sets whether the player is invulnerable to damage.
    pub fn set_invulnerable(&self, invulnerable: bool) {
        self.0.set_invulnerable(invulnerable);
    }

    /// Returns the player's inventory handle for managing main storage, armor, and equipment.
    #[must_use]
    pub fn get_inventory(&self) -> PlayerInventory {
        self.0.clone()
    }

    /// Returns the player's ender chest inventory handle.
    #[must_use]
    pub fn get_ender_chest(&self) -> Inventory {
        Inventory::PlayerEnderChest(self.0.clone())
    }

    /// Returns the index of the currently selected hotbar slot (0-8).
    #[must_use]
    pub fn get_selected_slot(&self) -> u8 {
        self.0.inventory.get_selected_slot()
    }

    /// Returns the item currently in the specified hand.
    #[must_use]
    pub fn get_item_in_hand(&self, hand: Hand) -> Option<ItemStack> {
        snapshot_stack(self.0.inventory().get_stack_in_hand(hand))
    }

    /// Returns the item in the specified inventory slot.
    #[must_use]
    pub fn get_inventory_item(&self, slot: u8) -> Option<ItemStack> {
        snapshot_stack(self.0.inventory().get_stack(slot as usize))
    }

    /// Sets the item in the specified hand.
    pub async fn set_item_in_hand(&self, hand: Hand, stack: Option<ItemStack>) {
        let stack = unpack_stack(stack).await;
        let slot = match hand {
            Hand::Right => self.0.inventory().get_selected_slot() as usize,
            Hand::Left => CorePlayerInventory::OFF_HAND_SLOT,
        };
        self.0.inventory().set_stack(slot, stack.clone());
        self.0.sync_hand_slot(slot, stack);
    }

    /// Sets the item in the specified inventory slot.
    pub async fn set_inventory_item(&self, slot: u8, stack: Option<ItemStack>) {
        let stack = unpack_stack(stack).await;
        self.0.inventory().set_stack(slot as usize, stack.clone());
        self.0.sync_hand_slot(slot as usize, stack);
    }

    /// Applies `amount` durability damage to the item in the specified equipment slot, respecting Unbreaking,
    /// firing item damage/break events, and syncing the player's inventory. Returns `true` if the item broke.
    #[api(blocking)]
    #[must_use]
    pub fn damage_item_in_slot(&self, slot: EquipmentSlot, amount: i32) -> bool {
        let internal_slot: InternalEquipmentSlot = slot.into();
        let Some(slot_index) = self.0.inventory().equipment_slot_index(&internal_slot) else {
            return false;
        };
        if self.0.inventory().get_slot(slot_index).is_empty() {
            return false;
        }
        self.0.damage_item_in_slot(&internal_slot, amount);
        self.0.inventory().get_slot(slot_index).is_empty()
    }

    /// Applies `amount` durability damage to the item in the player's main hand, respecting Unbreaking,
    /// firing item damage/break events, and syncing the player's inventory. Returns `true` if the item broke.
    #[api(blocking)]
    #[must_use]
    pub fn damage_held_item(&self, amount: i32) -> bool {
        let slot_index = self.0.inventory().get_selected_slot() as usize;
        if self.0.inventory().get_slot(slot_index).is_empty() {
            return false;
        }
        self.0.damage_held_item(amount);
        self.0.inventory().get_slot(slot_index).is_empty()
    }

    /// Applies `amount` durability damage to the given item stack as this player (respecting Unbreaking and firing
    /// `PlayerItemDamageEvent` / `PlayerItemBreakEvent`). Returns `true` if the item broke.
    #[api(blocking)]
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned item-stack handle"
    )]
    pub fn damage_item_stack(&self, item: ItemStack, amount: i32) -> bool {
        let mut stack_clone = item.blocking_lock().clone();
        let result = self.0.damage_item_stack(&mut stack_clone, amount);
        if result != DamageResult::Untouched {
            *item.blocking_lock() = stack_clone;
        }
        result == DamageResult::Broken
    }

    /// Breaks the block at `pos` in the player's world as this player (matching Bukkit's `Player#breakBlock`),
    /// checking game mode and tool restrictions, firing `BlockBreakEvent`, dropping loot with the held tool's
    /// enchantments (Fortune / Silk Touch), damaging the held tool, adding exhaustion, and updating statistics.
    #[api(blocking)]
    #[must_use]
    pub fn break_block(&self, pos: BlockPos) -> bool {
        self.0.break_block(&self.0.world(), &pos.into())
    }

    /// Returns whether the player can harvest drops from the block at `pos` with their currently held item.
    #[must_use]
    pub fn can_harvest_block(&self, pos: BlockPos) -> bool {
        let (block, state) = self.0.world().get_block_and_state(&pos.into());
        self.0.can_harvest(state, block)
    }

    /// Returns the player's current mining speed against the block at `pos` (accounting for held tool, Efficiency, effects, and water/air state).
    #[must_use]
    pub fn get_mining_speed(&self, pos: BlockPos) -> f32 {
        let block = self.0.world().get_block(&pos.into());
        self.0.get_mining_speed(block)
    }

    /// Returns the item in the specified ender chest slot (0-26).
    #[must_use]
    pub fn get_ender_chest_item(&self, slot: u8) -> Option<ItemStack> {
        snapshot_stack(self.0.ender_chest_inventory().get_stack(slot as usize))
    }

    /// Sets the item in the specified ender chest slot (0-26).
    pub async fn set_ender_chest_item(&self, slot: u8, stack: Option<ItemStack>) {
        let stack = unpack_stack(stack).await;
        self.0
            .ender_chest_inventory()
            .set_stack(slot as usize, stack.clone());

        if let Some(sync_id) = open_ender_chest_sync_id(&self.0) {
            let stack_serializer = ItemStackSerializer::from(stack);
            let packet =
                CSetContainerSlot::new(sync_id as i8, 0, i16::from(slot), &stack_serializer);
            self.0.send_client_packet(&packet).await;
        }
    }

    /// Clears all items from the player's ender chest.
    pub async fn clear_ender_chest(&self) {
        self.0.ender_chest_inventory().clear();

        if let Some(sync_id) = open_ender_chest_sync_id(&self.0) {
            let empty_serializer = ItemStackSerializer::from(CoreItemStack::EMPTY.clone());
            for slot in 0..27 {
                let packet = CSetContainerSlot::new(sync_id as i8, 0, slot, &empty_serializer);
                self.0.send_client_packet(&packet).await;
            }
        }
    }

    /// Opens the player's ender chest inventory screen for them.
    #[api(blocking)]
    pub fn open_ender_chest(&self) {
        self.0.open_ender_chest();
    }

    /// Returns the player's current health.
    #[must_use]
    pub fn get_health(&self) -> f32 {
        self.0.living_entity.health.load()
    }

    /// Sets the player's current health.
    pub fn set_health(&self, health: f32) {
        self.0.set_health(health);
    }

    /// Returns the player's maximum health.
    #[must_use]
    pub fn get_max_health(&self) -> f32 {
        self.0.living_entity.get_max_health()
    }

    /// Sets the player's maximum health.
    pub fn set_max_health(&self, max_health: f32) {
        self.0.set_max_health(max_health);
    }

    /// Returns the player's food level (0-20).
    #[must_use]
    pub fn get_food_level(&self) -> u8 {
        self.0.hunger_manager.level.load()
    }

    /// Sets the player's food level.
    #[api(blocking)]
    pub fn set_food_level(&self, food_level: u8) {
        self.0.set_food_level(food_level);
    }

    /// Returns the player's food saturation level.
    #[must_use]
    pub fn get_saturation(&self) -> f32 {
        self.0.hunger_manager.saturation.load()
    }

    /// Sets the player's food saturation level.
    pub fn set_saturation(&self, saturation: f32) {
        self.0.set_saturation(saturation);
    }

    /// Returns the player's food exhaustion level.
    #[must_use]
    pub fn get_exhaustion(&self) -> f32 {
        self.0.get_exhaustion()
    }

    /// Sets the player's food exhaustion level.
    pub fn set_exhaustion(&self, exhaustion: f32) {
        self.0.set_exhaustion(exhaustion);
    }

    /// Returns the player's current absorption amount.
    #[must_use]
    pub fn get_absorption(&self) -> f32 {
        self.0.get_absorption()
    }

    /// Sets the player's current absorption amount.
    pub fn set_absorption(&self, absorption: f32) {
        self.0.set_absorption(absorption);
    }

    /// Returns the player's total experience level.
    #[must_use]
    pub fn get_experience_level(&self) -> i32 {
        self.0.experience_level.load(Ordering::Relaxed)
    }

    /// Returns the player's progress toward the next level (0.0 to 1.0).
    #[must_use]
    pub fn get_experience_progress(&self) -> f32 {
        self.0.experience_progress.load()
    }

    /// Returns the total experience points the player has.
    #[must_use]
    pub fn get_experience_points(&self) -> i32 {
        self.0.experience_points.load(Ordering::Relaxed)
    }

    /// Sets the player's total experience level.
    #[api(blocking)]
    pub fn set_experience_level(&self, level: i32) {
        self.0.set_experience_level(level, true);
    }

    /// Sets the player's progress toward the next level.
    #[api(blocking)]
    pub fn set_experience_progress(&self, progress: f32) {
        self.0.set_experience(
            self.0.experience_level.load(Ordering::Relaxed),
            progress,
            self.0.experience_points.load(Ordering::Relaxed),
        );
    }

    /// Sets the player's total experience points.
    #[api(blocking)]
    pub fn set_experience_points(&self, points: i32) {
        self.0.set_experience(
            self.0.experience_level.load(Ordering::Relaxed),
            self.0.experience_progress.load(),
            points,
        );
    }

    /// Adds experience levels to the player.
    #[api(blocking)]
    pub fn add_experience_levels(&self, levels: i32) {
        self.0.add_experience_levels(levels);
    }

    /// Adds experience points to the player.
    #[api(blocking)]
    pub fn add_experience_points(&self, points: i32) {
        self.0.add_experience_points(points);
    }

    /// Returns the total experience points required to advance from the player's current level to the next level.
    #[must_use]
    pub fn get_exp_to_level(&self) -> i32 {
        points_in_level(self.0.experience_level.load(Ordering::Relaxed))
    }

    /// Returns whether the player is currently flying.
    #[must_use]
    pub fn is_flying(&self) -> bool {
        self.0.is_flying()
    }

    /// Sets whether the player should be flying.
    pub fn set_flying(&self, flying: bool) {
        let mut abilities = lock_ignore_poison(&self.0.abilities);
        abilities.flying = flying;
        drop(abilities);
        self.0.send_abilities_update();
    }

    /// Returns the player's current abilities.
    #[must_use]
    pub fn get_abilities(&self) -> PlayerAbilities {
        let abilities = lock_ignore_poison(&self.0.abilities);
        PlayerAbilities {
            invulnerable: abilities.invulnerable,
            flying: abilities.flying,
            allow_flying: abilities.allow_flying,
            creative: abilities.creative,
            allow_modify_world: abilities.allow_modify_world,
            fly_speed: abilities.fly_speed,
            walk_speed: abilities.walk_speed,
        }
    }

    /// Updates the player's abilities.
    pub fn set_abilities(&self, abilities: PlayerAbilities) {
        let mut target = lock_ignore_poison(&self.0.abilities);
        target.invulnerable = abilities.invulnerable;
        target.flying = abilities.flying;
        target.allow_flying = abilities.allow_flying;
        target.creative = abilities.creative;
        target.allow_modify_world = abilities.allow_modify_world;
        target.fly_speed = abilities.fly_speed;
        target.walk_speed = abilities.walk_speed;
        drop(target);
        self.0.send_abilities_update();
    }

    /// Returns the player's IP address.
    #[must_use]
    pub fn get_ip(&self) -> String {
        self.0.get_ip()
    }

    /// Returns the player's current skin textures.
    #[must_use]
    pub fn get_skin(&self) -> Option<PlayerSkin> {
        self.0
            .gameprofile
            .properties
            .load()
            .iter()
            .find(|p| p.name.as_ref() == "textures")
            .map(|p| PlayerSkin {
                value: p.value.to_string(),
                signature: p.signature.as_ref().map(ToString::to_string),
            })
    }

    /// Updates the player's skin textures.
    /// Note: this only updates the fields, it doesn't reload the skin.
    pub fn set_skin(&self, skin: PlayerSkin) {
        let mut properties = (**self.0.gameprofile.properties.load()).clone();
        properties.retain(|p| p.name.as_ref() != "textures");
        properties.push(Property {
            name: "textures".into(),
            value: skin.value.into(),
            signature: skin.signature.map(Into::into),
        });
        self.0.gameprofile.properties.store(Arc::new(properties));
    }

    /// Returns which skin parts are visible.
    #[must_use]
    pub fn get_skin_parts(&self) -> SkinParts {
        SkinParts::from(self.0.config.load().skin_parts)
    }

    /// Sets which skin parts are visible.
    pub fn set_skin_parts(&self, parts: SkinParts) {
        let mut config = (**self.0.config.load()).clone();
        config.skin_parts = parts.into();
        self.0.config.store(Arc::new(config));
        self.0.send_client_information();
    }

    /// Overrides the time of day shown to this player.
    pub fn set_player_time(&self, time: u64, relative: bool) {
        self.0.set_player_time(time, relative);
    }

    /// Resets the player's time to sync with the server world time.
    pub fn reset_player_time(&self) {
        self.0.reset_player_time();
    }

    /// Returns the custom time set for this player, if any.
    #[must_use]
    pub fn get_player_time(&self) -> Option<u64> {
        self.0.get_player_time()
    }

    /// Checks if the custom player time is relative to the world time.
    #[must_use]
    pub fn is_player_time_relative(&self) -> bool {
        self.0.is_player_time_relative()
    }

    /// Overrides the weather condition shown to this player.
    pub fn set_player_weather(&self, weather: PlayerWeather) {
        self.0.set_player_weather(weather.into());
    }

    /// Resets the player's weather to match the server world weather.
    pub fn reset_player_weather(&self) {
        self.0.reset_player_weather();
    }

    /// Returns the custom weather set for this player, if any.
    #[must_use]
    pub fn get_player_weather(&self) -> Option<PlayerWeather> {
        self.0.get_player_weather().map(Into::into)
    }

    /// Sets the position where the player's compass points.
    pub fn set_compass_target(&self, pos: Position) {
        self.0.set_compass_target(InternalBlockPos::new(
            pos.0 as i32,
            pos.1 as i32,
            pos.2 as i32,
        ));
    }

    /// Returns the position where the player's compass currently points.
    #[must_use]
    pub fn get_compass_target(&self) -> Position {
        let target = self
            .0
            .get_compass_target()
            .unwrap_or(InternalBlockPos::new(0, 0, 0));
        (
            f64::from(target.0.x),
            f64::from(target.0.y),
            f64::from(target.0.z),
        )
    }

    /// Sets the player's custom respawn / bed location.
    pub fn set_respawn_location(&self, pos: Position) {
        self.0.set_respawn_location(InternalBlockPos::new(
            pos.0 as i32,
            pos.1 as i32,
            pos.2 as i32,
        ));
    }

    /// Returns the player's custom respawn / bed location, if set.
    #[must_use]
    pub fn get_respawn_location(&self) -> Option<Position> {
        self.0
            .get_respawn_location()
            .map(|p| (f64::from(p.0.x), f64::from(p.0.y), f64::from(p.0.z)))
    }

    /// Returns the dimension identifier and block position of the player's last death, if recorded.
    #[must_use]
    pub fn get_last_death_location(&self) -> Option<(String, BlockPos)> {
        let guard = lock_ignore_poison(&self.0.last_death_location);
        guard
            .as_ref()
            .map(|(dim, pos)| (dim.clone(), (*pos).into()))
    }

    /// Returns the view distance reported by the player's client settings.
    #[must_use]
    pub fn get_client_view_distance(&self) -> u8 {
        self.0.config.load().view_distance.get()
    }

    /// Hides another player from this player's view (vanish).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned player handle"
    )]
    pub fn hide_player(&self, other: Self) {
        self.0.hide_player(other.0.gameprofile.id);
    }

    /// Shows a previously hidden player to this player.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned player handle"
    )]
    pub fn show_player(&self, other: Self) {
        self.0.show_player(other.0.gameprofile.id);
    }

    /// Checks if this player can see another specified player.
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned player handle"
    )]
    pub fn can_see(&self, other: Self) -> bool {
        self.0.can_see(&other.0.gameprofile.id)
    }

    /// Checks if this player can see another specified player.
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned player handle"
    )]
    pub fn can_see_player(&self, other: Self) -> bool {
        self.0.can_see(&other.0.gameprofile.id)
    }

    /// Sets the tab list ping / latency indicator in milliseconds.
    pub fn set_tab_list_ping(&self, latency_ms: i32) {
        self.0.set_tab_list_ping(latency_ms);
    }

    /// Sets a client-side item cooldown overlay.
    pub fn set_item_cooldown(&self, item_id: &str, ticks: i32) {
        self.0.set_item_cooldown(item_id, ticks);
    }

    /// Returns the remaining cooldown ticks for an item, if active.
    #[must_use]
    pub fn get_item_cooldown(&self, item_id: &str) -> Option<i32> {
        self.0.get_item_cooldown(item_id)
    }

    /// Checks if an item is currently on cooldown.
    #[must_use]
    pub fn has_item_cooldown(&self, item_id: &str) -> bool {
        self.0.has_item_cooldown(item_id)
    }

    /// Performs a ray-trace from the player's eye position in looking direction to find the targeted block.
    #[must_use]
    pub fn ray_trace_block(
        &self,
        max_distance: f64,
        include_fluids: bool,
    ) -> Option<RayTraceBlockResult> {
        let start = self.0.living_entity.entity.get_eye_pos();
        let direction = self.0.living_entity.entity.get_looking_vector();
        let end = start + direction * max_distance;
        let world = self.0.living_entity.entity.world.load_full();

        world
            .ray_trace_block(start, end, include_fluids)
            .map(Into::into)
    }

    /// Performs a ray-trace from the player's eye position in looking direction to find the targeted entity.
    #[must_use]
    pub fn ray_trace_entity(&self, max_distance: f64) -> Option<RayTraceEntityResult> {
        let start = self.0.living_entity.entity.get_eye_pos();
        let direction = self.0.living_entity.entity.get_looking_vector();
        let end = start + direction * max_distance;
        let world = self.0.living_entity.entity.world.load_full();
        let self_id = self.0.living_entity.entity.entity_id;

        world
            .ray_trace_entities(start, end)
            .into_iter()
            .find(|(hit_entity, _, _)| hit_entity.get_entity().entity_id != self_id)
            .map(Into::into)
    }

    /// Returns the entity currently targeted in the looking direction within the specified distance.
    #[must_use]
    pub fn get_target_entity(&self, max_distance: f64) -> Option<Entity> {
        self.ray_trace_entity(max_distance).map(|r| r.entity)
    }

    /// Raycasts from the player's eyes to find the block being targeted.
    #[must_use]
    pub fn get_target_block(&self, max_distance: u32) -> Option<Position> {
        self.0
            .get_target_block(
                &self.0.living_entity.entity.world.load_full(),
                f64::from(max_distance),
            )
            .map(|p| (f64::from(p.0.x), f64::from(p.0.y), f64::from(p.0.z)))
    }

    /// Performs a raycast from the player's eyes to find the exact block and face being targeted.
    #[must_use]
    pub fn get_target_block_exact(
        &self,
        max_distance: f64,
        include_fluids: bool,
    ) -> Option<RayTraceBlockResult> {
        self.ray_trace_block(max_distance, include_fluids)
    }

    /// Launches a projectile from the player's eyes in their line of sight.
    #[must_use]
    pub const fn launch_projectile(&self, r#type: ProjectileType) -> Option<Entity> {
        let _ = r#type;
        None
    }

    /// Returns the progress of the specified advancement for this player, if the advancement exists.
    #[must_use]
    pub fn get_advancement_progress(&self, advancement_id: &str) -> Option<AdvancementProgress> {
        let advancement = find_advancement(advancement_id)?;
        let guard = lock_ignore_poison(&self.0.advancements);
        let progress = guard.progress.map.get(advancement).map_or_else(
            || AdvancementProgress {
                advancement_id: advancement.id.to_string(),
                done: false,
                awarded_criteria: Vec::new(),
                remaining_criteria: advancement
                    .criteria
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            },
            |progress| AdvancementProgress {
                advancement_id: advancement.id.to_string(),
                done: progress.is_done(),
                awarded_criteria: progress
                    .get_completed_criteria()
                    .map(|s| s.to_string())
                    .collect(),
                remaining_criteria: progress
                    .get_remaining_criteria()
                    .map(|s| s.to_string())
                    .collect(),
            },
        );
        Some(progress)
    }

    /// Awards a specific criterion of an advancement to the player.
    /// Returns true if the criterion was successfully awarded (was not already completed).
    #[api(blocking)]
    #[must_use]
    pub fn award_advancement_criterion(&self, advancement_id: &str, criterion: &str) -> bool {
        let Some(advancement) = find_advancement(advancement_id) else {
            return false;
        };
        let result = {
            let mut guard = lock_ignore_poison(&self.0.advancements);
            guard.award(advancement, criterion)
        };
        PlayerAdvancement::finish_award(&self.0, advancement, result);
        if result.awarded() {
            let mut guard = lock_ignore_poison(&self.0.advancements);
            guard.flush_dirty(&self.0, true);
        }
        result.awarded()
    }

    /// Revokes a specific criterion of an advancement from the player.
    /// Returns true if the criterion was successfully revoked (was previously completed).
    #[must_use]
    pub fn revoke_advancement_criterion(&self, advancement_id: &str, criterion: &str) -> bool {
        let Some(advancement) = find_advancement(advancement_id) else {
            return false;
        };
        let mut guard = lock_ignore_poison(&self.0.advancements);
        let revoked = guard.revoke(advancement, criterion);
        if revoked {
            guard.flush_dirty(&self.0, true);
        }
        revoked
    }

    /// Awards all criteria of the specified advancement to the player.
    /// Returns true if any criterion was newly awarded.
    #[api(blocking)]
    #[must_use]
    pub fn award_advancement(&self, advancement_id: &str) -> bool {
        let Some(advancement) = find_advancement(advancement_id) else {
            return false;
        };
        let result = {
            let mut guard = lock_ignore_poison(&self.0.advancements);
            let progress = guard.progress.get_mut_or_start_progress(advancement);
            if progress.is_done() {
                return false;
            }
            let remaining: Vec<Arc<str>> = progress.get_remaining_criteria().collect();
            let mut result = AdvancementAward::default();
            for criterion in remaining {
                result = result.combine(guard.award(advancement, &criterion));
            }
            result
        };
        PlayerAdvancement::finish_award(&self.0, advancement, result);
        if result.awarded() {
            let mut guard = lock_ignore_poison(&self.0.advancements);
            guard.flush_dirty(&self.0, true);
        }
        result.awarded()
    }

    /// Revokes all criteria of the specified advancement from the player.
    /// Returns true if any criterion was newly revoked.
    #[must_use]
    pub fn revoke_advancement(&self, advancement_id: &str) -> bool {
        let Some(advancement) = find_advancement(advancement_id) else {
            return false;
        };
        let mut guard = lock_ignore_poison(&self.0.advancements);
        let progress = guard.progress.get_mut_or_start_progress(advancement);
        if !progress.has_progress() {
            return false;
        }
        let completed: Vec<Arc<str>> = progress.get_completed_criteria().collect();
        let mut any_revoked = false;
        for criterion in completed {
            if guard.revoke(advancement, &criterion) {
                any_revoked = true;
            }
        }
        if any_revoked {
            guard.flush_dirty(&self.0, true);
        }
        any_revoked
    }

    /// Checks whether the player has completed the specified advancement.
    #[must_use]
    pub fn has_advancement(&self, advancement_id: &str) -> bool {
        let Some(advancement) = find_advancement(advancement_id) else {
            return false;
        };
        let guard = lock_ignore_poison(&self.0.advancements);
        guard
            .progress
            .map
            .get(advancement)
            .is_some_and(pumpkin_core::entity::player::advancement::AdvancementProgress::is_done)
    }

    /// Returns a list of all advancement IDs completed by this player.
    #[must_use]
    pub fn get_completed_advancements(&self) -> Vec<String> {
        let guard = lock_ignore_poison(&self.0.advancements);
        guard
            .progress
            .map
            .iter()
            .filter(|(_, p)| p.is_done())
            .map(|(adv, _)| adv.id.to_string())
            .collect()
    }

    /// Returns the ID of the currently selected advancement tab for this player, if any.
    #[must_use]
    pub fn get_selected_advancement_tab(&self) -> Option<String> {
        let guard = lock_ignore_poison(&self.0.advancements);
        guard.last_selected_tab.map(|adv| adv.id.to_string())
    }

    /// Sets the selected advancement tab for this player (must be a root advancement ID).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an optional string"
    )]
    pub fn set_selected_advancement_tab(&self, tab_id: Option<String>) {
        let target_adv = tab_id.as_deref().and_then(find_advancement);
        let mut guard = lock_ignore_poison(&self.0.advancements);
        guard.set_selected_tab(target_adv);
    }

    /// Returns a Java-specific player handle, if the player is connected via Java Edition.
    ///
    /// This allows access to Java-exclusive features like sending specific packets
    /// or retrieving the client brand.
    #[must_use]
    pub fn as_java(&self) -> Option<JavaPlayer> {
        matches!(self.0.client.as_ref(), ClientPlatform::Java(_))
            .then(|| JavaPlayer(self.0.clone()))
    }

    /// Returns a Bedrock-specific player handle, if the player is connected via Bedrock Edition.
    ///
    /// This allows access to Bedrock-exclusive features like custom forms
    /// or detailed device information.
    #[must_use]
    pub fn as_bedrock(&self) -> Option<BedrockPlayer> {
        matches!(self.0.client.as_ref(), ClientPlatform::Bedrock(_))
            .then(|| BedrockPlayer(self.0.clone()))
    }

    /// Returns the remote TCP/UDP port of the player's connection.
    #[must_use]
    pub fn get_port(&self) -> u16 {
        self.0.client.address().port()
    }

    /// Clears the player's custom display name override.
    pub fn clear_display_name(&self) {
        self.0.set_display_name(None);
    }

    /// Sends the current health, food, and saturation state to the player's client.
    pub fn send_health(&self) {
        self.0.send_health();
    }

    /// Clears and resets any title displayed on the player's screen.
    pub fn reset_title(&self) {
        self.0.try_enqueue_packet_editioned(
            &CClearTitle::new(true),
            &CSetTitle::new(TitleType::Reset, String::new(), 0, 0, 0),
        );
    }

    /// Puts the player to sleep at the specified bed block position.
    pub fn sleep(&self, pos: BlockPos) {
        self.0.sleep(pos.into());
    }

    /// Wakes the player up from sleeping.
    #[api(blocking)]
    pub fn wake_up(&self) {
        self.0.stop_sleep_in_bed(false, true);
    }

    /// Clears the player's custom respawn point.
    pub fn clear_respawn_location(&self) {
        *lock_ignore_poison(&self.0.respawn_point) = None;
        self.0.respawn_location.store(None);
    }

    /// Sets the player's respawn point in the specified world with full orientation and forced flag.
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned world handle"
    )]
    pub fn set_respawn_location_full(
        &self,
        world: World,
        pos: BlockPos,
        yaw: f32,
        pitch: f32,
        force: bool,
    ) {
        self.0
            .set_respawn_point(world.dimension.clone(), pos.into(), yaw, pitch, force);
    }

    /// Returns the player's respawn point as `(dimension-name, block-pos, yaw, pitch)`, if set.
    #[must_use]
    pub fn get_respawn_location_full(&self) -> Option<(String, BlockPos, f32, f32)> {
        let guard = lock_ignore_poison(&self.0.respawn_point);
        guard.as_ref().map(|pt| {
            (
                pt.dimension.minecraft_name.to_string(),
                pt.position.into(),
                pt.yaw,
                pt.pitch,
            )
        })
    }

    /// Plays a sound effect with an explicit seed at a position for this player.
    pub fn play_sound_at_with_seed(
        &self,
        pos: Position,
        sound: Sound,
        category: SoundCategory,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) -> HostResult<(), String> {
        let sound_data = sound?;
        self.0.play_sound(
            sound_data as u16,
            category,
            &pos.into(),
            volume,
            pitch,
            seed,
        );
        Ok(())
    }

    /// Plays an entity-attached sound effect with an explicit seed for this player (Java Edition only).
    pub fn play_entity_sound(
        &self,
        entity_id: i32,
        sound: Sound,
        category: SoundCategory,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) -> HostResult<(), String> {
        let sound_data = sound?;
        if let Some(client) = self.0.client.java() {
            let packet = CEntitySoundEffect::new(
                IdOr::Id(sound_data as u16),
                category,
                entity_id.into(),
                volume,
                pitch,
                seed,
            );
            client.try_send_packet(&packet);
        }
        Ok(())
    }

    /// Spawns particles with Java `CParticle` extra data bytes and force flag visible only to this player (Java Edition only).
    #[expect(
        clippy::too_many_arguments,
        reason = "Matches the released v0.2 WIT signature"
    )]
    pub fn spawn_particle_raw(
        &self,
        particle: Particle,
        force: bool,
        pos: Position,
        offset: Position,
        max_speed: f32,
        count: i32,
        data: &[u8],
    ) -> HostResult<(), String> {
        let particle_data = particle?;
        if let Some(client) = self.0.client.java() {
            let packet = CParticle::new(
                force,
                false,
                pos.into(),
                Vector3::from(offset).to_f32_lossy(),
                max_speed,
                count,
                VarInt(particle_data as i32),
                data,
            );
            client.try_send_packet(&packet);
        }
        Ok(())
    }

    /// Sends a low-level bossbar update packet keyed by UUID (0=add, 1=remove, 2=health, 3=title, 4=style, 5=flags).
    #[expect(
        clippy::too_many_arguments,
        reason = "Matches the released v0.2 WIT signature"
    )]
    pub fn send_bossbar_raw(
        &self,
        id: Uuid,
        action: u8,
        title: Option<TextComponent>,
        health: f32,
        color: u8,
        division: u8,
        bossbar_flags: u8,
    ) {
        let bossbar_uuid = uuid::Uuid::from(id);
        let color = match color {
            0 => BossbarColor::Pink,
            1 => BossbarColor::Blue,
            2 => BossbarColor::Red,
            3 => BossbarColor::Green,
            4 => BossbarColor::Yellow,
            5 => BossbarColor::Purple,
            _ => BossbarColor::White,
        };
        let division = match division {
            1 => BossbarDivisions::Notches6,
            2 => BossbarDivisions::Notches10,
            3 => BossbarDivisions::Notches12,
            4 => BossbarDivisions::Notches20,
            _ => BossbarDivisions::NoDivision,
        };
        let flags = BossbarFlags::from_bits_truncate(bossbar_flags);
        match action {
            0 => {
                let bar = Bossbar {
                    uuid: bossbar_uuid,
                    title: title.unwrap_or_else(|| TextComponent::text("")),
                    health: health.clamp(0.0, 1.0),
                    color,
                    division,
                    flags,
                };
                self.0.send_bossbar(&bar);
            }
            1 => self.0.remove_bossbar(bossbar_uuid),
            2 => self
                .0
                .update_bossbar_health(&bossbar_uuid, health.clamp(0.0, 1.0)),
            3 => {
                if let Some(title) = title {
                    self.0.update_bossbar_title(&bossbar_uuid, title);
                }
            }
            4 => self.0.update_bossbar_style(&bossbar_uuid, color, division),
            5 => self.0.update_bossbar_flags(&bossbar_uuid, flags),
            _ => {}
        }
    }
}

/// A handle to a player connected via the Java Edition.
#[repr(transparent)]
#[derive(RefCast)]
pub struct JavaPlayer(pub Arc<CorePlayer>);

impl<'a> From<&'a Arc<CorePlayer>> for &'a JavaPlayer {
    fn from(player: &'a Arc<CorePlayer>) -> Self {
        JavaPlayer::ref_cast(player)
    }
}

#[api(resource, mapped)]
impl JavaPlayer {
    /// Returns the Minecraft Java Edition version of the player.
    pub fn get_version(&self) -> HostResult<JavaMinecraftVersion> {
        let client = self.0.client.java().ok_or("Not a java player")?;
        Ok(client.version.load())
    }

    /// Returns the network connection ID assigned when the client connected.
    pub fn get_connection_id(&self) -> HostResult<u64> {
        let client = self.0.client.java().ok_or("Not a java player")?;
        Ok(client.id)
    }

    /// Returns the brand of the player's client (e.g., "vanilla", "fabric").
    pub fn get_brand(&self) -> HostResult<String> {
        let client = self.0.client.java().ok_or("Not a java player")?;
        Ok(client.brand.load().as_ref().clone().unwrap_or_default())
    }

    /// Returns the server address the player used to connect.
    pub fn get_server_address(&self) -> HostResult<String> {
        let client = self.0.client.java().ok_or("Not a java player")?;
        Ok(client.server_address.clone())
    }

    /// Returns the player's configuration settings.
    #[must_use]
    pub fn get_settings(&self) -> JavaPlayerSettings {
        let config = self.0.config.load();
        JavaPlayerSettings {
            locale: config.locale.clone(),
            view_distance: config.view_distance.get(),
            chat_mode: config.chat_mode.clone().into(),
            chat_colors: config.chat_colors,
            skin_parts: SkinParts::from(config.skin_parts),
            main_hand: config.main_hand,
            text_filtering: config.text_filtering,
            server_listing: config.server_listing,
        }
    }

    /// Sends a Java-specific clientbound packet to the player.
    #[api(blocking)]
    pub fn send_packet(&self, packet: JavaPacket) -> HostResult<()> {
        let client = self.0.client.java().ok_or("Not a java player")?;
        if let Some(bytes) = packet {
            client.try_enqueue_packet_data(bytes);
        }
        Ok(())
    }

    /// Sends an already-encoded clientbound packet directly to the player without re-observing it.
    pub fn send_raw_packet(&self, packet_id: i32, payload: &[u8]) -> HostResult<()> {
        let client = self.0.client.java().ok_or("Not a java player")?;
        client.try_enqueue_raw_packet_direct(packet_id, payload);
        Ok(())
    }

    /// Enqueues already-framed clientbound packet bytes directly without firing `PacketSentEvent`.
    pub fn send_raw_packet_data_unobserved(&self, data: Vec<u8>) -> HostResult<()> {
        let client = self.0.client.java().ok_or("Not a java player")?;
        client.try_enqueue_packet_data_unobserved(Bytes::from(data));
        Ok(())
    }

    /// Sends a custom payload packet (plugin message) to the player.
    pub async fn send_custom_payload(&self, channel: &str, data: &[u8]) {
        if let ClientPlatform::Java(_) = self.0.client.as_ref() {
            self.0
                .send_client_packet(&CCustomPayload::new(channel, data))
                .await;
        }
    }

    /// Shows a dialog to the player.
    pub async fn show_dialog(&self, dialog: Dialog) {
        let protocol_dialog = ProtocolDialog::from(dialog);
        if let Some(server) = self.0.world().server.upgrade() {
            let mut event = DialogShowEvent::new(self.0.clone(), protocol_dialog.clone());
            event = server.plugin_manager.fire(&server, event).await;
            if event.cancelled {
                return;
            }
        }

        if let ClientPlatform::Java(client) = self.0.client.as_ref() {
            match client.connection_state.load() {
                ConnectionState::Config => {
                    client.try_send_packet(&CConfigShowDialog::new(IdOr::Value(
                        DialogNBT::from_dialog(&protocol_dialog),
                    )));
                }
                ConnectionState::Play => {
                    client.try_send_packet(&CPlayShowDialog::new(IdOr::Value(
                        DialogNBT::from_dialog(&protocol_dialog),
                    )));
                }
                _ => {}
            }
        }
    }

    /// Clears any currently shown dialog for the player.
    pub async fn clear_dialog(&self) {
        if let Some(server) = self.0.world().server.upgrade() {
            let mut event = DialogClearEvent::new(self.0.clone());
            event = server.plugin_manager.fire(&server, event).await;
            if event.cancelled {
                return;
            }
        }

        if let ClientPlatform::Java(client) = self.0.client.as_ref() {
            match client.connection_state.load() {
                ConnectionState::Config => {
                    client.try_send_packet(&CConfigClearDialog::new());
                }
                ConnectionState::Play => {
                    client.try_send_packet(&CPlayClearDialog::new());
                }
                _ => {}
            }
        }
    }

    /// Returns the Java scoreboard handle for this player.
    #[must_use]
    pub fn get_scoreboard(&self) -> Scoreboard {
        Scoreboard::Player(self.0.clone())
    }

    /// Resets the player's custom Java scoreboard back to the world scoreboard.
    pub fn reset_scoreboard(&self) {
        self.0.reset_scoreboard();
    }

    /// Sends a resource pack to the Java player.
    #[api(blocking)]
    pub fn send_resource_pack(&self, pack: JavaResourcePack) {
        let id = uuid::Uuid::from(pack.id);
        if let ClientPlatform::Java(client) = self.0.client.as_ref() {
            client.try_send_packet(&CAddResourcePack::new(
                &id,
                &pack.url,
                &pack.hash,
                pack.forced,
                pack.prompt_message,
            ));
        }
    }

    /// Removes a specific resource pack by UUID for the Java player.
    #[api(blocking)]
    pub fn remove_resource_pack(&self, id: Uuid) {
        let id = uuid::Uuid::from(id);
        if let ClientPlatform::Java(client) = self.0.client.as_ref() {
            client.try_send_packet(&CRemoveResourcePack::new(Some(&id)));
        }
    }

    /// Clears all custom resource packs for the Java player.
    #[api(blocking)]
    pub fn clear_resource_packs(&self) {
        if let ClientPlatform::Java(client) = self.0.client.as_ref() {
            client.try_send_packet(&CRemoveResourcePack::new(None));
        }
    }

    /// Kicks the Java player with the specified options.
    pub async fn kick(&self, options: JavaKickOptions) {
        if options.log_to_console {
            tracing::info!(
                "Kicking Java player {} ({}): {}",
                self.0.gameprofile.name,
                self.0.gameprofile.id,
                options.reason.clone().to_pretty_console()
            );
        }

        if let Some(server) = self.0.world().server.upgrade()
            && let Some(player_arc) = self.0.world().get_player_by_uuid(self.0.gameprofile.id)
        {
            let mut event =
                PlayerKickEvent::new(player_arc, options.reason.clone().to_pretty_console());
            event = server.plugin_manager.fire(&server, event).await;
            if event.cancelled {
                return;
            }
        }

        let send_packet = options.teardown_policy != SocketTeardownPolicy::DropConnection;
        if let ClientPlatform::Java(java) = self.0.client.as_ref() {
            java.kick_explicit(&options.reason, send_packet).await;
        }
    }

    /// Sends a clientbound `GameEvent` packet to the Java player.
    pub fn send_game_event(&self, event: ClientGameEvent, value: f32) {
        self.0.send_game_event(event.into(), value);
    }

    /// Sends an entity status / animation event packet to the Java player for a specific entity ID.
    pub fn send_entity_status(&self, entity_id: i32, status: EntityStatus) {
        let packet = CEntityStatus::new(entity_id, (status as u8).cast_signed());
        self.0.try_send_client_packet(&packet);
    }
}

/// A handle to a player connected via the Bedrock Edition.
#[repr(transparent)]
#[derive(RefCast)]
pub struct BedrockPlayer(pub Arc<CorePlayer>);

impl<'a> From<&'a Arc<CorePlayer>> for &'a BedrockPlayer {
    fn from(player: &'a Arc<CorePlayer>) -> Self {
        BedrockPlayer::ref_cast(player)
    }
}

#[api(resource, mapped)]
impl BedrockPlayer {
    /// Returns the Minecraft Bedrock Edition version of the player.
    #[must_use]
    pub fn get_version(&self) -> BedrockMinecraftVersion {
        if let ClientPlatform::Bedrock(client) = self.0.client.as_ref() {
            client.version.load().into()
        } else {
            BedrockMinecraftVersion::Unknown
        }
    }

    /// Returns the raw Bedrock network protocol version spoken by the client.
    #[must_use]
    pub fn get_protocol_version(&self) -> u32 {
        if let ClientPlatform::Bedrock(client) = self.0.client.as_ref() {
            client.protocol_version.load(Ordering::Relaxed)
        } else {
            0
        }
    }

    /// Returns the network connection ID assigned when the client connected.
    #[must_use]
    pub fn get_connection_id(&self) -> u64 {
        if let ClientPlatform::Bedrock(client) = self.0.client.as_ref() {
            client.id
        } else {
            0
        }
    }

    /// Returns the player's configuration settings.
    pub fn get_settings(&self) -> HostResult<BedrockPlayerSettings> {
        let ClientPlatform::Bedrock(client) = self.0.client.as_ref() else {
            return Err("not a bedrock player");
        };
        let data = client.client_data.load();
        (**data)
            .as_ref()
            .ok_or("client data not available")
            .map(|data| BedrockPlayerSettings {
                game_version: data.game_version.clone(),
                device_os: BedrockDeviceOs::from(data.device_os),
                device_id: data.device_id.clone(),
                device_model: data.device_model.clone(),
                language_code: data.language_code.clone(),
                current_input_mode: BedrockInputMode::from(data.current_input_mode),
                default_input_mode: BedrockInputMode::from(data.default_input_mode),
                ui_profile: BedrockUiProfile::from(data.ui_profile),
                gui_scale: data.gui_scale,
                is_editor_mode: data.client_is_editor_capable,
                max_view_distance: data.max_view_distance,
                memory_tier: data.memory_tier,
                graphics_mode: BedrockGraphicsMode::from(data.graphics_mode),
                playfab_id: data.play_fab_id.clone(),
                client_random_id: data.client_random_id,
                platform_offline_id: data.platform_offline_id.clone(),
                platform_online_id: data.platform_online_id.clone(),
                skin_id: data.skin_id.clone(),
                arm_size: data.arm_size.clone(),
                is_persona_skin: data.persona_skin,
                is_premium_skin: data.premium_skin,
                is_trusted_skin: data.trusted_skin,
            })
    }

    /// Returns whether a specific Bedrock-only ability is enabled for the player.
    #[must_use]
    pub fn get_ability(&self, ability: BedrockAbility) -> bool {
        let abilities = lock_ignore_poison(&self.0.abilities);
        match Ability::from(ability) {
            Ability::Build | Ability::Mine => abilities.allow_modify_world,
            Ability::Invulnerable => abilities.invulnerable,
            Ability::Flying => abilities.flying,
            Ability::MayFly => abilities.allow_flying,
            Ability::Instabuild => abilities.creative,
            _ => false,
        }
    }

    /// Sets whether a specific Bedrock-only ability is enabled for the player.
    pub fn set_ability(&self, ability: BedrockAbility, value: bool) {
        {
            let mut abilities = lock_ignore_poison(&self.0.abilities);
            match Ability::from(ability) {
                Ability::Build | Ability::Mine => abilities.allow_modify_world = value,
                Ability::Invulnerable => abilities.invulnerable = value,
                Ability::Flying => abilities.flying = value,
                Ability::MayFly => abilities.allow_flying = value,
                Ability::Instabuild => abilities.creative = value,
                _ => {}
            }
        }
        self.0.send_abilities_update();
    }

    /// Returns whether a specific Bedrock-only status flag is enabled for the player.
    ///
    /// Status flags control things like whether the player is on fire, sneaking,
    /// sprinting, or has specific visual effects.
    #[must_use]
    pub fn get_status_flag(&self, flag: BedrockStatusFlag) -> bool {
        let flag_index = flag.to_flag_index();
        if flag_index < 64 {
            let flags = self
                .0
                .living_entity
                .entity
                .bedrock_flags
                .load(Ordering::Relaxed);
            (flags & (1 << flag_index)) != 0
        } else {
            let flags = self
                .0
                .living_entity
                .entity
                .bedrock_flags_two
                .load(Ordering::Relaxed);
            (flags & (1 << (flag_index - 64))) != 0
        }
    }

    /// Sets whether a specific Bedrock-only status flag is enabled for the player.
    ///
    /// This can be used to manually trigger client-side visual states.
    pub async fn set_status_flag(&self, flag: BedrockStatusFlag, value: bool) {
        let flag_index = flag.to_flag_index();
        if flag_index < 64 {
            let mut flags = self
                .0
                .living_entity
                .entity
                .bedrock_flags
                .load(Ordering::Relaxed);
            if value {
                flags |= 1 << flag_index;
            } else {
                flags &= !(1 << flag_index);
            }
            self.0
                .living_entity
                .entity
                .bedrock_flags
                .store(flags, Ordering::Relaxed);
        } else {
            let mut flags = self
                .0
                .living_entity
                .entity
                .bedrock_flags_two
                .load(Ordering::Relaxed);
            if value {
                flags |= 1 << (flag_index - 64);
            } else {
                flags &= !(1 << (flag_index - 64));
            }
            self.0
                .living_entity
                .entity
                .bedrock_flags_two
                .store(flags, Ordering::Relaxed);
        }

        let mut metadata = SyncedActorDataList(HashMap::new());
        metadata.set(
            entity_data_key::FLAGS,
            MetadataValue::Int64(
                self.0
                    .living_entity
                    .entity
                    .bedrock_flags
                    .load(Ordering::Relaxed),
            ),
        );
        metadata.set(
            entity_data_key::FLAGS_TWO,
            MetadataValue::Int64(
                self.0
                    .living_entity
                    .entity
                    .bedrock_flags_two
                    .load(Ordering::Relaxed),
            ),
        );

        let packet = CSetActorData {
            target_runtime_id: VarULong(self.0.get_entity().entity_id as u64),
            actor_data: metadata,
            synced_properties: PropertySyncData {
                int_entries_list: HashMap::new(),
                float_entries_list: HashMap::new(),
            },
            tick: VarULong(0),
        };

        if let ClientPlatform::Bedrock(client) = self.0.client.as_ref() {
            client.send_packet(&packet).await;
        }
    }

    /// Sends a Bedrock-specific clientbound packet to the player.
    pub async fn send_packet(&self, packet: BedrockPacket) {
        if let Some(bytes) = packet {
            self.0.client.send_packet_now_data(bytes).await;
        }
    }

    /// Sends an already-encoded clientbound Bedrock game packet directly to the player.
    pub fn send_raw_packet(&self, packet_id: u16, payload: &[u8]) {
        if let ClientPlatform::Bedrock(client) = self.0.client.as_ref() {
            client.try_enqueue_raw_packet_direct(packet_id, payload);
        }
    }

    /// Opens a Bedrock custom form for the player.
    pub async fn open_form(&self, form: Form) -> u32 {
        let ClientPlatform::Bedrock(client) = self.0.client.as_ref() else {
            return 0;
        };
        let form_id = client.next_form_id.fetch_add(1, Ordering::Relaxed);
        let locale_str = self.0.config.load().locale.clone();
        let locale = Locale::from_str(&locale_str).unwrap_or(Locale::EnUs);
        let form_json = form.to_json(locale);
        let packet = CModalFormRequest {
            form_id: VarUInt(form_id),
            form_ui_json: form_json.to_string(),
        };
        client.send_packet(&packet).await;
        form_id
    }

    /// Returns the Bedrock scoreboard handle for this player.
    #[must_use]
    pub fn get_scoreboard(&self) -> BedrockScoreboard {
        self.0.clone()
    }

    /// Resets the player's custom Bedrock scoreboard back to the world scoreboard.
    pub fn reset_scoreboard(&self) {
        self.0.reset_scoreboard();
    }

    /// Sends resource packs information to the Bedrock player.
    pub async fn send_resource_packs_info(&self, info: BedrockResourcePacksInfo) {
        let ClientPlatform::Bedrock(client) = self.0.client.as_ref() else {
            return;
        };
        let entries = info
            .packs
            .into_iter()
            .map(|p| PackInfoData {
                pack_id_version: PackIdVersion::new(uuid::Uuid::from(p.id), p.version),
                pack_size: p.size,
                cdn_url: p.download_url,
                content_key: p.content_key.unwrap_or_default(),
                subpack_name: p.sub_pack_name.unwrap_or_default(),
                content_identity: p.content_id.unwrap_or_default(),
                has_scripts: p.has_scripts,
                is_addon_pack: p.addon_pack,
                is_ray_tracing_capable: p.rtx_enabled,
            })
            .collect();

        let world_template_id = info
            .world_template_id
            .map_or_else(uuid::Uuid::nil, uuid::Uuid::from);

        let packs_info = CResourcePacksInfo {
            resource_pack_required: info.required,
            has_addon_packs: info.has_addon_packs,
            has_scripts: info.has_scripts,
            force_disable_vibrant_visuals: info.is_vibrant_visuals_force_disabled,
            world_template_id_and_version: PackIdVersion::new(
                world_template_id,
                info.world_template_version.unwrap_or_default(),
            ),
            resource_packs: entries,
        };

        client.send_packet(&packs_info).await;
    }

    /// Kicks the Bedrock player with the specified options.
    pub async fn kick(&self, options: BedrockKickOptions) {
        if options.log_to_console {
            tracing::info!(
                "Kicking Bedrock player {} ({}) [Reason: {:?}]: {}",
                self.0.gameprofile.name,
                self.0.gameprofile.id,
                options.reason,
                options.message
            );
        }

        if let Some(server) = self.0.world().server.upgrade()
            && let Some(player_arc) = self.0.world().get_player_by_uuid(self.0.gameprofile.id)
        {
            let mut event = PlayerKickEvent::new(player_arc, options.message.clone());
            event = server.plugin_manager.fire(&server, event).await;
            if event.cancelled {
                return;
            }
        }

        let send_packet = options.teardown_policy != SocketTeardownPolicy::DropConnection;
        if let ClientPlatform::Bedrock(bedrock) = self.0.client.as_ref() {
            bedrock
                .kick_explicit(
                    options.reason,
                    options.message,
                    options.skip_message,
                    options.filtered_message,
                    send_packet,
                )
                .await;
        }
    }
}

/// Returns a list of all players in a specific world.
#[api]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "The v0.2 WIT signature takes an owned world handle"
)]
pub fn get_world_players(world_ref: World) -> Vec<Player> {
    world_ref
        .players
        .load()
        .iter()
        .cloned()
        .map(Player)
        .collect()
}
