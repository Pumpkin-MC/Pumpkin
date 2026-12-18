// Last verified for v2169

use std::{
    collections::HashMap,
    io::{Cursor, Write},
};

use crate::{
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    serial::{PacketRead, PacketWrite},
};
use pumpkin_macros::packet;
use pumpkin_nbt::{Nbt, deserializer::NbtReadHelperBedrock};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use std::io::Error;

/// Sent by the server to update metadata and Molang properties of an entity (e.g. name tags, fire, scale).
#[derive(PacketWrite)]
#[packet(39)]
pub struct CSetActorData {
    /// The unique runtime ID of the entity being updated
    pub target_runtime_id: VarULong,
    /// A map of entity metadata properties (e.g., flags, name tags, scale)
    pub actor_data: SyncedActorDataList,
    /// Dynamic properties synced between client and server
    pub synced_properties: PropertySyncData,
    /// The server tick at which this update occurred
    pub tick: VarULong,
}

impl CSetActorData {
    /// Checks whether the metadata payload updates the given key for this actor.
    ///
    /// # Errors
    /// Returns an error if a metadata entry needed for the check cannot be decoded.
    pub fn updates_key(
        payload: &[u8],
        actor: VarULong,
        protocol: u32,
        target_key: u32,
    ) -> Result<bool, Error> {
        Self::find_field(payload, actor, protocol, target_key, |_, _| Ok(()))
            .map(|field| field.is_some())
    }

    /// Reads a signed 64-bit metadata field for the given actor.
    ///
    /// # Errors
    /// Returns an error if a field needed for the search cannot be decoded or the
    /// requested field has a different type.
    pub fn long_field(
        payload: &[u8],
        actor: VarULong,
        protocol: u32,
        target_key: u32,
    ) -> Result<Option<i64>, Error> {
        Self::find_field(payload, actor, protocol, target_key, |kind, input| {
            if kind != 7 {
                return Err(Error::other("Expected a signed long actor metadata field"));
            }
            VarLong::read(input).map(|value| value.0)
        })
    }

    /// Reads a 32-bit floating-point metadata field for the given actor.
    ///
    /// # Errors
    /// Returns an error if a field needed for the search cannot be decoded or the
    /// requested field has a different type.
    pub fn float_field(
        payload: &[u8],
        actor: VarULong,
        protocol: u32,
        target_key: u32,
    ) -> Result<Option<f32>, Error> {
        Self::find_field(payload, actor, protocol, target_key, |kind, input| {
            if kind != 3 {
                return Err(Error::other("Expected a float actor metadata field"));
            }
            f32::read(input)
        })
    }

    fn find_field<T>(
        payload: &[u8],
        actor: VarULong,
        protocol: u32,
        target_key: u32,
        read_field: impl FnOnce(u32, &mut Cursor<&[u8]>) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        const METADATA_DISCRIMINANT_PROTOCOL: u32 = 2168;

        let mut input = Cursor::new(payload);
        if VarULong::read(&mut input)?.0 != actor.0 {
            return Ok(None);
        }

        let count = VarUInt::read(&mut input)?.0;
        for _ in 0..count {
            let key = VarUInt::read(&mut input)?.0;
            let kind = VarUInt::read(&mut input)?.0;
            // Bedrock 1.26.40 added a variant discriminant before the payload's type byte.
            if protocol >= METADATA_DISCRIMINANT_PROTOCOL
                && u32::from(u8::read(&mut input)?) != kind
            {
                return Err(Error::other("Inconsistent actor metadata type"));
            }
            if key == target_key {
                return read_field(kind, &mut input).map(Some);
            }
            match kind {
                0 => {
                    u8::read(&mut input)?;
                }
                1 => {
                    i16::read(&mut input)?;
                }
                2 => {
                    VarInt::read(&mut input)?;
                }
                3 => {
                    f32::read(&mut input)?;
                }
                4 => {
                    String::read(&mut input)?;
                }
                5 => {
                    Nbt::read(&mut NbtReadHelperBedrock::new(&mut input)).map_err(Error::other)?;
                }
                6 => {
                    BlockPos::read(&mut input)?;
                }
                7 => {
                    VarLong::read(&mut input)?;
                }
                8 => {
                    Vector3::<f32>::read(&mut input)?;
                }
                _ => return Err(Error::other("Unknown actor metadata type")),
            }
        }
        Ok(None)
    }
}

/// A map of metadata property keys to their typed values.
#[derive(Clone)]
pub struct SyncedActorDataList(pub HashMap<u32, MetadataValue>);

impl Default for SyncedActorDataList {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncedActorDataList {
    #[must_use]
    pub fn new() -> Self {
        Self(HashMap::new())
    }
}

impl SyncedActorDataList {
    pub fn set(&mut self, key: u32, value: MetadataValue) {
        self.0.insert(key, value);
    }

    /// Lays `other` over `self`. Flag words are OR'd so base flags (gravity, collision, ...)
    /// survive, every other key is replaced.
    pub fn merge(&mut self, other: Self) {
        for (key, value) in other.0 {
            let value = match (self.0.get(&key), value) {
                (Some(MetadataValue::Int64(base)), MetadataValue::Int64(extra))
                    if key == entity_data_key::FLAGS || key == entity_data_key::FLAGS_TWO =>
                {
                    MetadataValue::Int64(base | extra)
                }
                (_, value) => value,
            };
            self.0.insert(key, value);
        }
    }

    pub fn set_flag(&mut self, key: u32, index: u8, value: bool) {
        if key == entity_data_key::PLAYER_FLAGS {
            let current_value = match self.0.get(&key) {
                Some(MetadataValue::Byte(v)) => *v,
                _ => 0,
            };
            let new_value = if value {
                current_value | (1i8 << index)
            } else {
                current_value & !(1i8 << index)
            };
            self.0.insert(key, MetadataValue::Byte(new_value));
        } else {
            let current_value = match self.0.get(&key) {
                Some(MetadataValue::Int64(v)) => *v,
                _ => 0,
            };
            let new_value = if value {
                current_value | (1i64 << index)
            } else {
                current_value & !(1i64 << index)
            };
            self.0.insert(key, MetadataValue::Int64(new_value));
        }
    }

    /// Sets an actor flag by index, automatically targeting [`entity_data_key::FLAGS`] for flags
    /// 0..63 and [`entity_data_key::FLAGS_TWO`] for flags 64..127.
    pub fn set_actor_flag(&mut self, flag_index: u32, value: bool) {
        if flag_index < 64 {
            self.set_flag(entity_data_key::FLAGS, flag_index as u8, value);
        } else {
            self.set_flag(entity_data_key::FLAGS_TWO, (flag_index - 64) as u8, value);
        }
    }
}

impl PacketWrite for SyncedActorDataList {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.0.len() as u32).write(writer)?;

        for (key, value) in &self.0 {
            VarUInt(*key).write(writer)?;
            VarUInt(value.type_id()).write(writer)?;
            (value.type_id() as u8).write(writer)?;
            value.write(writer)?;
        }
        Ok(())
    }
}

#[derive(Clone)]
pub enum MetadataValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Float(f32),
    String(String),
    CompoundTag,
    ItemPos(BlockPos),
    Int64(i64),
    Vec3(Vector3<f32>),
}

impl MetadataValue {
    #[must_use]
    pub const fn type_id(&self) -> u32 {
        match self {
            Self::Byte(_) => 0,
            Self::Short(_) => 1,
            Self::Int(_) => 2,
            Self::Float(_) => 3,
            Self::String(_) => 4,
            Self::CompoundTag => 5,
            Self::ItemPos(_) => 6,
            Self::Int64(_) => 7,
            Self::Vec3(_) => 8,
        }
    }

    pub fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match self {
            Self::Byte(v) => v.write(writer),
            Self::Short(v) => v.write(writer),
            Self::Int(v) => VarInt(*v).write(writer),
            Self::Float(v) => v.write(writer),
            Self::String(v) => v.write(writer),
            Self::CompoundTag => Err(Error::other("CompoundTag not implemented")),
            Self::ItemPos(v) => v.write(writer),
            Self::Int64(v) => VarLong(*v).write(writer),
            Self::Vec3(v) => v.write(writer),
        }
    }
}

#[derive(Default)]
pub struct PropertySyncData {
    pub int_entries_list: std::collections::HashMap<u32, i32>,
    pub float_entries_list: std::collections::HashMap<u32, f32>,
}

/// Bedrock's client-visible Creaking poses, in the order sent in the schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum CreakingState {
    Neutral,
    HostileObserved,
    HostileUnobserved,
    Twitching,
    Crumbling,
}

/// The order of these entries defines the integer indices in both actor packets.
#[derive(Clone, Copy)]
enum CreakingProperty {
    SwayingTicks,
    State,
}

const CREAKING_PROPERTIES: [CreakingProperty; 2] =
    [CreakingProperty::SwayingTicks, CreakingProperty::State];

/// Declares the Creaking's Molang properties during Bedrock login (protocol 2259).
#[packet(165)]
pub struct CCreakingPropertySchema;

impl PacketWrite for CCreakingPropertySchema {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        use pumpkin_nbt::{Nbt, NbtCompound, tag::NbtTag};

        let properties = CREAKING_PROPERTIES.map(|property| {
            let mut entry = NbtCompound::new();
            match property {
                CreakingProperty::SwayingTicks => {
                    entry.put_string("name", "minecraft:creaking_swaying_ticks".into());
                    entry.put_int("type", 0);
                    entry.put_int("min", 0);
                    entry.put_int("max", 6);
                }
                CreakingProperty::State => {
                    entry.put_string("name", "minecraft:creaking_state".into());
                    entry.put_int("type", 3);
                    let states = [
                        "neutral",
                        "hostile_observed",
                        "hostile_unobserved",
                        "twitching",
                        "crumbling",
                    ];
                    entry.put_list(
                        "enum",
                        states.map(|name| NbtTag::String(name.into())).into(),
                    );
                }
            }
            NbtTag::Compound(entry)
        });
        let mut root = NbtCompound::new();
        root.put_string("type", "minecraft:creaking".into());
        root.put_list("properties", properties.into());
        writer.write_all(&Nbt::new(String::new(), root).write_bedrock())
    }
}

impl PropertySyncData {
    #[must_use]
    pub fn creaking(swaying_ticks: i32, state: CreakingState) -> Self {
        let values = CREAKING_PROPERTIES.map(|property| match property {
            CreakingProperty::SwayingTicks => swaying_ticks,
            CreakingProperty::State => state as i32,
        });
        Self {
            int_entries_list: (0..).zip(values).collect(),
            float_entries_list: HashMap::new(),
        }
    }
}

impl PacketWrite for PropertySyncData {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.int_entries_list.len() as u32).write(writer)?;
        for (key, value) in &self.int_entries_list {
            VarUInt(*key).write(writer)?;
            VarInt(*value).write(writer)?;
        }

        VarUInt(self.float_entries_list.len() as u32).write(writer)?;
        for (key, value) in &self.float_entries_list {
            VarUInt(*key).write(writer)?;
            value.write(writer)?;
        }
        Ok(())
    }
}
pub mod entity_data_key {
    pub const FLAGS: u32 = 0;
    pub const STRUCTURAL_INTEGRITY: u32 = 1;
    pub const VARIANT: u32 = 2;
    pub const COLOR_INDEX: u32 = 3;
    pub const NAME: u32 = 4;
    pub const OWNER: u32 = 5;
    pub const TARGET: u32 = 6;
    pub const AIR_SUPPLY: u32 = 7;
    pub const EFFECT_COLOR: u32 = 8;
    pub const EFFECT_AMBIENCE: u32 = 9;
    pub const JUMP_DURATION: u32 = 10;
    pub const HURT: u32 = 11;
    pub const HURT_DIRECTION: u32 = 12;
    pub const ROW_TIME_LEFT: u32 = 13;
    pub const ROW_TIME_RIGHT: u32 = 14;
    pub const VALUE: u32 = 15;
    pub const DISPLAY_TILE_RUNTIME_ID: u32 = 16;
    pub const DISPLAY_OFFSET: u32 = 17;
    pub const CUSTOM_DISPLAY: u32 = 18;
    pub const SWELL: u32 = 19;
    pub const OLD_SWELL: u32 = 20;
    pub const SWELL_DIRECTION: u32 = 21;
    pub const CHARGE_AMOUNT: u32 = 22;
    pub const CARRY_BLOCK_RUNTIME_ID: u32 = 23;
    pub const CLIENT_EVENT: u32 = 24;
    pub const USING_ITEM: u32 = 25;
    pub const PLAYER_FLAGS: u32 = 26;
    pub const PLAYER_INDEX: u32 = 27;
    pub const BED_POSITION: u32 = 28;
    pub const POWER_X: u32 = 29;
    pub const POWER_Y: u32 = 30;
    pub const POWER_Z: u32 = 31;
    pub const AUX_POWER: u32 = 32;
    pub const FISH_X: u32 = 33;
    pub const FISH_Z: u32 = 34;
    pub const FISH_ANGLE: u32 = 35;
    pub const AUX_VALUE_DATA: u32 = 36;
    pub const LEASH_HOLDER: u32 = 37;
    pub const SCALE: u32 = 38;
    pub const HAS_NPC: u32 = 39;
    pub const NPC_DATA: u32 = 40;
    pub const ACTIONS: u32 = 41;
    pub const AIR_SUPPLY_MAX: u32 = 42;
    pub const MARK_VARIANT: u32 = 43;
    pub const CONTAINER_TYPE: u32 = 44;
    pub const CONTAINER_SIZE: u32 = 45;
    pub const CONTAINER_STRENGTH_MODIFIER: u32 = 46;
    pub const BLOCK_TARGET: u32 = 47;
    pub const INVULNERABLE_TICKS: u32 = 48;
    pub const TARGET_A: u32 = 49;
    pub const TARGET_B: u32 = 50;
    pub const TARGET_C: u32 = 51;
    pub const AERIAL_ATTACK: u32 = 52;
    pub const WIDTH: u32 = 53;
    pub const HEIGHT: u32 = 54;
    pub const FUSE_TIME: u32 = 55;
    pub const SEAT_OFFSET: u32 = 56;
    pub const SEAT_LOCK_PASSENGER_ROTATION: u32 = 57;
    pub const SEAT_LOCK_PASSENGER_ROTATION_DEGREES: u32 = 58;
    pub const SEAT_ROTATION_OFFSET: u32 = 59;
    pub const SEAT_ROTATION_OFFSET_DEGREES: u32 = 60;
    pub const DATA_RADIUS: u32 = 61;
    pub const DATA_WAITING: u32 = 62;
    pub const DATA_PARTICLE: u32 = 63;
    pub const PEEK_ID: u32 = 64;
    pub const ATTACH_FACE: u32 = 65;
    pub const ATTACHED: u32 = 66;
    pub const ATTACHED_POSITION: u32 = 67;
    pub const TRADE_TARGET: u32 = 68;
    pub const CAREER: u32 = 69;
    pub const HAS_COMMAND_BLOCK: u32 = 70;
    pub const COMMAND_NAME: u32 = 71;
    pub const LAST_COMMAND_OUTPUT: u32 = 72;
    pub const TRACK_COMMAND_OUTPUT: u32 = 73;
    pub const CONTROLLING_SEAT_INDEX: u32 = 74;
    pub const STRENGTH: u32 = 75;
    pub const STRENGTH_MAX: u32 = 76;
    pub const DATA_SPELL_CASTING_COLOR: u32 = 77;
    pub const DATA_LIFETIME_TICKS: u32 = 78;
    pub const POSE_INDEX: u32 = 79;
    pub const DATA_TICK_OFFSET: u32 = 80;
    pub const ALWAYS_SHOW_NAME_TAG: u32 = 81;
    pub const COLOR_TWO_INDEX: u32 = 82;
    pub const NAME_AUTHOR: u32 = 83;
    pub const SCORE: u32 = 84;
    pub const BALLOON_ANCHOR: u32 = 85;
    pub const PUFFED_STATE: u32 = 86;
    pub const BUBBLE_TIME: u32 = 87;
    pub const AGENT: u32 = 88;
    pub const SITTING_AMOUNT: u32 = 89;
    pub const SITTING_AMOUNT_PREVIOUS: u32 = 90;
    pub const EATING_COUNTER: u32 = 91;
    pub const FLAGS_TWO: u32 = 92;
    pub const LAYING_AMOUNT: u32 = 93;
    pub const LAYING_AMOUNT_PREVIOUS: u32 = 94;
    pub const DATA_DURATION: u32 = 95;
    pub const DATA_SPAWN_TIME: u32 = 96;
    pub const DATA_CHANGE_RATE: u32 = 97;
    pub const DATA_CHANGE_ON_PICKUP: u32 = 98;
    pub const DATA_PICKUP_COUNT: u32 = 99;
    pub const INTERACT_TEXT: u32 = 100;
    pub const TRADE_TIER: u32 = 101;
    pub const MAX_TRADE_TIER: u32 = 102;
    pub const TRADE_EXPERIENCE: u32 = 103;
    pub const SKIN_ID: u32 = 104;
    pub const SPAWNING_FRAMES: u32 = 105;
    pub const COMMAND_BLOCK_TICK_DELAY: u32 = 106;
    pub const COMMAND_BLOCK_EXECUTE_ON_FIRST_TICK: u32 = 107;
    pub const AMBIENT_SOUND_INTERVAL: u32 = 108;
    pub const AMBIENT_SOUND_INTERVAL_RANGE: u32 = 109;
    pub const AMBIENT_SOUND_EVENT_NAME: u32 = 110;
    pub const FALL_DAMAGE_MULTIPLIER: u32 = 111;
    pub const NAME_RAW_TEXT: u32 = 112;
    pub const CAN_RIDE_TARGET: u32 = 113;
    pub const LOW_TIER_CURED_TRADE_DISCOUNT: u32 = 114;
    pub const HIGH_TIER_CURED_TRADE_DISCOUNT: u32 = 115;
    pub const NEARBY_CURED_TRADE_DISCOUNT: u32 = 116;
    pub const NEARBY_CURED_DISCOUNT_TIME_STAMP: u32 = 117;
    pub const HIT_BOX: u32 = 118;
    pub const IS_BUOYANT: u32 = 119;
    pub const FREEZING_EFFECT_STRENGTH: u32 = 120;
    pub const BUOYANCY_DATA: u32 = 121;
    pub const GOAT_HORN_COUNT: u32 = 122;
    pub const BASE_RUNTIME_ID: u32 = 123;
    pub const MOVEMENT_SOUND_DISTANCE_OFFSET: u32 = 124;
    pub const HEARTBEAT_INTERVAL_TICKS: u32 = 125;
    pub const HEARTBEAT_SOUND_EVENT: u32 = 126;
    pub const PLAYER_LAST_DEATH_POSITION: u32 = 127;
    pub const PLAYER_LAST_DEATH_DIMENSION: u32 = 128;
    pub const PLAYER_HAS_DIED: u32 = 129;
    pub const COLLISION_BOX: u32 = 130;
    pub const VISIBLE_MOB_EFFECTS: u32 = 131;
    pub const FILTERED_NAME: u32 = 132;
    pub const ENTER_BED_POSITION: u32 = 133;
    pub const SEAT_THIRD_PERSON_CAMERA_RADIUS: u32 = 134;
    pub const SEAT_CAMERA_RELAX_DISTANCE_SMOOTHING: u32 = 135;
    pub const AIM_ASSIST_PRIORITY_PRESET_ID: u32 = 136;
    pub const AIM_ASSIST_PRIORITY_CATEGORY_ID: u32 = 137;
    pub const AIM_ASSIST_PRIORITY_ACTOR_ID: u32 = 138;
    pub const ARROW_SHOOTER_ID: u32 = 139;
    pub const FIREWORK_DIRECTION: u32 = 140;
    pub const FIREWORK_SHOOTER_ID: u32 = 141;
}

pub mod entity_data_flag {
    pub const ON_FIRE: u32 = 0;
    pub const SNEAKING: u32 = 1;
    pub const RIDING: u32 = 2;
    pub const SPRINTING: u32 = 3;
    pub const USING_ITEM: u32 = 4;
    pub const INVISIBLE: u32 = 5;
    pub const TEMPTED: u32 = 6;
    pub const IN_LOVE: u32 = 7;
    pub const SADDLED: u32 = 8;
    pub const POWERED: u32 = 9;
    pub const IGNITED: u32 = 10;
    pub const BABY: u32 = 11;
    pub const CONVERTING: u32 = 12;
    pub const CRITICAL: u32 = 13;
    pub const SHOW_NAME: u32 = 14;
    pub const ALWAYS_SHOW_NAME: u32 = 15;
    pub const NO_AI: u32 = 16;
    pub const SILENT: u32 = 17;
    pub const WALL_CLIMBING: u32 = 18;
    pub const CLIMB: u32 = 19;
    pub const SWIM: u32 = 20;
    pub const FLY: u32 = 21;
    pub const WALK: u32 = 22;
    pub const RESTING: u32 = 23;
    pub const SITTING: u32 = 24;
    pub const ANGRY: u32 = 25;
    pub const INTERESTED: u32 = 26;
    pub const CHARGED: u32 = 27;
    pub const TAMED: u32 = 28;
    pub const ORPHANED: u32 = 29;
    pub const LEASHED: u32 = 30;
    pub const SHEARED: u32 = 31;
    pub const GLIDING: u32 = 32;
    pub const ELDER: u32 = 33;
    pub const MOVING: u32 = 34;
    pub const BREATHING: u32 = 35;
    pub const CHESTED: u32 = 36;
    pub const STACKABLE: u32 = 37;
    pub const SHOW_BOTTOM: u32 = 38;
    pub const STANDING: u32 = 39;
    pub const SHAKING: u32 = 40;
    pub const IDLING: u32 = 41;
    pub const CASTING: u32 = 42;
    pub const CHARGING: u32 = 43;
    pub const KEYBOARD_CONTROLLED: u32 = 44;
    pub const POWER_JUMP: u32 = 45;
    pub const DASH: u32 = 46;
    pub const LINGERING: u32 = 47;
    pub const HAS_COLLISION: u32 = 48;
    pub const HAS_GRAVITY: u32 = 49;
    pub const FIRE_IMMUNE: u32 = 50;
    pub const DANCING: u32 = 51;
    pub const ENCHANTED: u32 = 52;
    pub const RETURN_TRIDENT: u32 = 53;
    pub const CONTAINER_PRIVATE: u32 = 54;
    pub const TRANSFORMING: u32 = 55;
    pub const DAMAGE_NEARBY_MOBS: u32 = 56;
    pub const SWIMMING: u32 = 57;
    pub const BRIBED: u32 = 58;
    pub const PREGNANT: u32 = 59;
    pub const LAYING_EGG: u32 = 60;
    pub const PASSENGER_CAN_PICK: u32 = 61;
    pub const TRANSITION_SITTING: u32 = 62;
    pub const EATING: u32 = 63;
    pub const LAYING_DOWN: u32 = 64;
    pub const SNEEZING: u32 = 65;
    pub const TRUSTING: u32 = 66;
    pub const ROLLING: u32 = 67;
    pub const SCARED: u32 = 68;
    pub const IN_SCAFFOLDING: u32 = 69;
    pub const OVER_SCAFFOLDING: u32 = 70;
    pub const DESCEND_THROUGH_BLOCK: u32 = 71;
    pub const BLOCKING: u32 = 72;
    pub const TRANSITION_BLOCKING: u32 = 73;
    pub const BLOCKED_USING_SHIELD: u32 = 74;
    pub const BLOCKED_USING_DAMAGED_SHIELD: u32 = 75;
    pub const SLEEPING: u32 = 76;
    pub const WANTS_TO_WAKE: u32 = 77;
    pub const TRADE_INTEREST: u32 = 78;
    pub const DOOR_BREAKER: u32 = 79;
    pub const BREAKING_OBSTRUCTION: u32 = 80;
    pub const DOOR_OPENER: u32 = 81;
    pub const CAPTAIN: u32 = 82;
    pub const STUNNED: u32 = 83;
    pub const ROARING: u32 = 84;
    pub const DELAYED_ATTACK: u32 = 85;
    pub const AVOIDING_MOBS: u32 = 86;
    pub const AVOIDING_BLOCK: u32 = 87;
    pub const FACING_TARGET_TO_RANGE_ATTACK: u32 = 88;
    pub const HIDDEN_WHEN_INVISIBLE: u32 = 89;
    pub const IN_UI: u32 = 90;
    pub const STALKING: u32 = 91;
    pub const EMOTING: u32 = 92;
    pub const CELEBRATING: u32 = 93;
    pub const ADMIRING: u32 = 94;
    pub const CELEBRATING_SPECIAL: u32 = 95;
    pub const OUT_OF_CONTROL: u32 = 96;
    pub const RAM_ATTACK: u32 = 97;
    pub const PLAYING_DEAD: u32 = 98;
    pub const IN_ASCENDING_BLOCK: u32 = 99;
    pub const OVER_DESCENDING_BLOCK: u32 = 100;
    pub const CROAKING: u32 = 101;
    pub const DIGEST_MOB: u32 = 102;
    pub const JUMP_GOAL: u32 = 103;
    pub const EMERGING: u32 = 104;
    pub const SNIFFING: u32 = 105;
    pub const DIGGING: u32 = 106;
    pub const SONIC_BOOM: u32 = 107;
    pub const HAS_DASH_TIMEOUT: u32 = 108;
    pub const PUSH_TOWARDS_CLOSEST_SPACE: u32 = 109;
    pub const SCENTING: u32 = 110;
    pub const RISING: u32 = 111;
    pub const FEELING_HAPPY: u32 = 112;
    pub const SEARCHING: u32 = 113;
    pub const CRAWLING: u32 = 114;
    pub const TIMER_FLAG_1: u32 = 115;
    pub const TIMER_FLAG_2: u32 = 116;
    pub const TIMER_FLAG_3: u32 = 117;
    pub const BODY_ROTATION_BLOCKED: u32 = 118;
    pub const RENDER_WHEN_INVISIBLE: u32 = 119;
    pub const BODY_ROTATION_AXIS_ALIGNED: u32 = 120;
    pub const COLLIDABLE: u32 = 121;
    pub const WASD_AIR_CONTROLLED: u32 = 122;
    pub const DOES_SERVER_AUTH_ONLY_DISMOUNT: u32 = 123;
    pub const BODY_ROTATION_ALWAYS_FOLLOWS_HEAD: u32 = 124;
    pub const CAN_USE_VERTICAL_MOVEMENT_ACTION: u32 = 125;
    pub const ROTATION_LOCKED_TO_VEHICLE: u32 = 126;
    pub const COUNT: u32 = 127;
}

#[cfg(test)]
mod tests {
    use super::{
        CSetActorData, Error, MetadataValue, PacketWrite, PropertySyncData, SyncedActorDataList,
        VarULong, entity_data_key,
    };

    #[test]
    fn reads_fields_from_a_serialized_metadata_update() -> Result<(), Error> {
        const PROTOCOL: u32 = 2259;
        let actor = VarULong(300);
        let long_fields = [
            (entity_data_key::FLAGS, i64::MIN),
            (entity_data_key::FLAGS_TWO, 1 << 20),
        ];
        let mut actor_data = SyncedActorDataList::new();
        for (key, value) in long_fields {
            actor_data.set(key, MetadataValue::Int64(value));
        }
        actor_data.set(entity_data_key::ROW_TIME_LEFT, MetadataValue::Float(1.5));
        let mut payload = Vec::new();
        CSetActorData {
            target_runtime_id: actor,
            actor_data,
            synced_properties: PropertySyncData::default(),
            tick: VarULong(42),
        }
        .write(&mut payload)?;

        // Looking up both long fields exercises skipping an earlier entry in any map order.
        for (key, value) in long_fields {
            assert!(CSetActorData::updates_key(&payload, actor, PROTOCOL, key)?);
            assert_eq!(
                CSetActorData::long_field(&payload, actor, PROTOCOL, key)?,
                Some(value)
            );
        }
        let absent_key = entity_data_key::ROW_TIME_RIGHT;
        assert!(!CSetActorData::updates_key(
            &payload, actor, PROTOCOL, absent_key
        )?);
        assert_eq!(
            CSetActorData::long_field(&payload, actor, PROTOCOL, absent_key)?,
            None
        );
        let other_actor = VarULong(301);
        let flags = entity_data_key::FLAGS;
        assert!(!CSetActorData::updates_key(
            &payload,
            other_actor,
            PROTOCOL,
            flags
        )?);
        assert_eq!(
            CSetActorData::long_field(&payload, other_actor, PROTOCOL, flags)?,
            None
        );
        let float_key = entity_data_key::ROW_TIME_LEFT;
        assert!(CSetActorData::updates_key(
            &payload, actor, PROTOCOL, float_key
        )?);
        assert!(CSetActorData::long_field(&payload, actor, PROTOCOL, float_key).is_err());
        assert_eq!(
            CSetActorData::float_field(&payload, actor, PROTOCOL, float_key)?.map(f32::to_bits),
            Some(1.5f32.to_bits())
        );
        assert!(CSetActorData::float_field(&payload, actor, PROTOCOL, absent_key)?.is_none());
        assert!(CSetActorData::float_field(&payload, actor, PROTOCOL, flags).is_err());
        Ok(())
    }

    #[test]
    fn creaking_property_schema_matches_actor_indices() -> Result<(), Box<dyn std::error::Error>> {
        use super::{CCreakingPropertySchema, CreakingState, PropertySyncData};
        use crate::{Packet, serial::PacketWrite};
        use pumpkin_nbt::{Nbt, deserializer::NbtReadHelperBedrock, tag::NbtTag};

        assert_eq!(CCreakingPropertySchema::PACKET_ID, 165);
        let mut bytes = Vec::new();
        CCreakingPropertySchema.write(&mut bytes)?;
        assert_eq!(&bytes[..2], &[10, 0]);
        let mut input = std::io::Cursor::new(bytes.as_slice());
        let schema = Nbt::read(&mut NbtReadHelperBedrock::new(&mut input))?;
        assert_eq!(input.position() as usize, bytes.len());
        assert_eq!(
            schema.root_tag.get_string("type"),
            Some("minecraft:creaking")
        );
        let Some([NbtTag::Compound(ticks), NbtTag::Compound(state)]) =
            schema.root_tag.get_list("properties")
        else {
            return Err("expected two Creaking property definitions".into());
        };
        assert_eq!(
            ticks.get_string("name"),
            Some("minecraft:creaking_swaying_ticks")
        );
        assert_eq!(ticks.get_int("type"), Some(0));
        assert_eq!(ticks.get_int("min"), Some(0));
        assert_eq!(ticks.get_int("max"), Some(6));
        assert_eq!(state.get_string("name"), Some("minecraft:creaking_state"));
        assert_eq!(state.get_int("type"), Some(3));
        let names = state.get_list("enum").ok_or("missing Creaking states")?;
        for (pose, name) in [
            (CreakingState::Neutral, "neutral"),
            (CreakingState::HostileObserved, "hostile_observed"),
            (CreakingState::HostileUnobserved, "hostile_unobserved"),
            (CreakingState::Twitching, "twitching"),
            (CreakingState::Crumbling, "crumbling"),
        ] {
            let data = PropertySyncData::creaking(6, pose);
            assert_eq!(data.int_entries_list[&0], 6);
            let index = usize::try_from(data.int_entries_list[&1])?;
            assert_eq!(names[index].extract_string(), Some(name));
        }
        Ok(())
    }

    #[test]
    fn partial_metadata_does_not_reset_flags() {
        let metadata = SyncedActorDataList::new();

        assert!(!metadata.0.contains_key(&entity_data_key::FLAGS));
        assert!(!metadata.0.contains_key(&entity_data_key::FLAGS_TWO));
        assert!(!metadata.0.contains_key(&entity_data_key::PLAYER_FLAGS));
    }

    #[test]
    fn actor_flag_sets_correct_flags_key() {
        use super::entity_data_flag;
        let mut metadata = SyncedActorDataList::new();

        metadata.set_actor_flag(entity_data_flag::BABY, true);
        metadata.set_actor_flag(entity_data_flag::SHAKING, true);

        if let Some(MetadataValue::Int64(flags)) = metadata.0.get(&entity_data_key::FLAGS) {
            assert_eq!(
                *flags & (1i64 << entity_data_flag::BABY),
                1i64 << entity_data_flag::BABY
            );
            assert_eq!(
                *flags & (1i64 << entity_data_flag::SHAKING),
                1i64 << entity_data_flag::SHAKING
            );
        } else {
            panic!("FLAGS key missing");
        }

        // Flag 64 (LAYING_DOWN) belongs to FLAGS_TWO
        metadata.set_actor_flag(entity_data_flag::LAYING_DOWN, true);
        if let Some(MetadataValue::Int64(flags_two)) = metadata.0.get(&entity_data_key::FLAGS_TWO) {
            assert_eq!(*flags_two & (1i64 << 0), 1i64 << 0);
        } else {
            panic!("FLAGS_TWO key missing");
        }
    }
}
