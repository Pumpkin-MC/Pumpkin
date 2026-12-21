// Last verified for v2259

use std::io::{Error, Write};

use crate::{
    bedrock::types::{
        ActorRuntimeID, PlayerInputTick, PropertySyncData, PropertySyncIntEntry,
        SyncedActorDataList,
    },
    serial::PacketWrite,
};
use pumpkin_macros::packet;

/// Sent by the server to update metadata and Molang properties of an entity (e.g. name tags, fire, scale).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-actor-data-packet/>
#[derive(PacketWrite)]
#[packet(39)]
pub struct CSetActorData {
    /// The unique runtime ID of the entity being updated
    pub target_runtime_id: ActorRuntimeID,
    /// A map of entity metadata properties (e.g., flags, name tags, scale)
    pub actor_data: SyncedActorDataList,
    /// Dynamic properties synced between client and server
    pub synced_properties: PropertySyncData,
    /// The server tick at which this update occurred
    pub tick: PlayerInputTick,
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
            int_entries_list: (0..)
                .zip(values)
                .map(|(property_index, data)| PropertySyncIntEntry {
                    property_index,
                    data,
                })
                .collect(),
            float_entries_list: Vec::new(),
        }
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
    use super::{SyncedActorDataList, entity_data_key};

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
            assert_eq!(data.int_entries_list[0].data, 6);
            let index = usize::try_from(data.int_entries_list[1].data)?;
            assert_eq!(names[index].extract_string(), Some(name));
        }
        Ok(())
    }

    #[test]
    fn partial_metadata_does_not_reset_flags() {
        let metadata = SyncedActorDataList::new();

        assert!(metadata.get(entity_data_key::FLAGS).is_none());
        assert!(metadata.get(entity_data_key::FLAGS_TWO).is_none());
        assert!(metadata.get(entity_data_key::PLAYER_FLAGS).is_none());
    }

    #[test]
    fn actor_flag_sets_correct_flags_key() {
        use super::entity_data_flag;
        use crate::bedrock::types::MetadataValue;
        let mut metadata = SyncedActorDataList::new();

        metadata.set_actor_flag(entity_data_flag::BABY, true);
        metadata.set_actor_flag(entity_data_flag::SHAKING, true);

        if let Some(MetadataValue::Int64(flags)) = metadata.get(entity_data_key::FLAGS) {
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
        if let Some(MetadataValue::Int64(flags_two)) = metadata.get(entity_data_key::FLAGS_TWO) {
            assert_eq!(*flags_two & (1i64 << 0), 1i64 << 0);
        } else {
            panic!("FLAGS_TWO key missing");
        }
    }

    #[test]
    fn actor_data_and_properties_encode_endstone_layout() -> Result<(), std::io::Error> {
        use super::{CreakingState, PropertySyncData};
        use crate::{bedrock::types::MetadataValue, serial::PacketWrite};

        let mut metadata = SyncedActorDataList::new();
        metadata.set(entity_data_key::FLAGS, MetadataValue::Int64(5));
        metadata.set(entity_data_key::NAME, MetadataValue::String("a".into()));
        let mut encoded = Vec::new();
        metadata.write(&mut encoded)?;
        assert_eq!(encoded, [2, 0, 7, 7, 10, 4, 4, 4, 1, b'a']);

        let mut encoded = Vec::new();
        PropertySyncData::creaking(6, CreakingState::Twitching).write(&mut encoded)?;
        assert_eq!(encoded, [2, 0, 12, 1, 6, 0]);
        Ok(())
    }
}
