//! Converts the values of packets between `pumpkin-protocol` and the plugin API.
//! `pumpkin-codegen` writes the implementations for the types that packets define themselves.
//!
//! WIT has no small and few unsigned types in the packets. Types of the same width are
//! reinterpreted, so `u32::MAX` is `-1` in the plugin API.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash};
use std::num::NonZero;

use bytes::Bytes;
use pumpkin_data::sound::Sound;
use pumpkin_nbt::{Nbt, compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::bedrock::client::set_actor_data::{MetadataValue, SyncedActorDataList};
use pumpkin_protocol::bedrock::enum_as_str::EnumAsStr;
use pumpkin_protocol::codec::{
    bitset::Bitset, lp_vector_3d::LpVector3d, var_int::VarInt, var_long::VarLong,
    var_uint::VarUInt, var_ulong::VarULong,
};
use pumpkin_protocol::java::client::play::CParticle;
use pumpkin_protocol::{IdOr, SoundEvent};
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_util::text::TextComponent;

use crate::common::{from_wit_nbt_tree, to_wit_nbt_tree};
use crate::pumpkin::plugin::{
    bedrock_packets, common::NbtTree as WitNbtTree, java_packets, uuid::Uuid as WitUuid,
};
use crate::uuid::UuidExt;

/// `None` if the plugin API cannot represent the value.
pub trait ToWit<W> {
    fn to_wit(&self) -> Option<W>;
}

/// `None` if the value does not fit into the packet.
pub trait FromWit<'a, W: ?Sized>: Sized {
    fn from_wit(value: &'a W) -> Option<Self>;
}

macro_rules! same {
    ($($ty:ty),*) => {$(
        impl ToWit<Self> for $ty {
            fn to_wit(&self) -> Option<Self> {
                Some(*self)
            }
        }
        impl FromWit<'_, Self> for $ty {
            fn from_wit(value: &Self) -> Option<Self> {
                Some(*value)
            }
        }
    )*};
}
same!(bool, i8, u8, i32, i64, f32, f64);

macro_rules! convert {
    ($($ty:ty => $wit:ty, |$rust:ident| $to:expr, |$value:ident| $from:expr;)*) => {$(
        impl ToWit<$wit> for $ty {
            fn to_wit(&self) -> Option<$wit> {
                let $rust = self;
                $to
            }
        }
        impl FromWit<'_, $wit> for $ty {
            fn from_wit($value: &$wit) -> Option<Self> {
                $from
            }
        }
    )*};
}
convert! {
    i16 => i32, |v| Some((*v).into()), |v| (*v).try_into().ok();
    u16 => i32, |v| Some((*v).into()), |v| (*v).try_into().ok();
    u32 => i32, |v| Some(v.cast_signed()), |v| Some(v.cast_unsigned());
    u64 => i64, |v| Some(v.cast_signed()), |v| Some(v.cast_unsigned());
    VarInt => i32, |v| Some(v.0), |v| Some(Self(*v));
    VarUInt => i32, |v| v.0.to_wit(), |v| u32::from_wit(v).map(Self);
    VarLong => i64, |v| Some(v.0), |v| Some(Self(*v));
    VarULong => i64, |v| v.0.to_wit(), |v| u64::from_wit(v).map(Self);
    NonZero<i32> => i32, |v| Some(v.get()), |v| Self::new(*v);
    Identifier => String, |v| Some(v.to_string()), |v| Self::try_from(v).ok();
    uuid::Uuid => WitUuid, |v| Some(WitUuid::to_wit(v)), |v| Some(WitUuid::from_wit(v));
    BlockPos => (i32, i32, i32), |v| Some((v.0.x, v.0.y, v.0.z)),
        |v| Some(Self::new(v.0, v.1, v.2));
    NbtCompound => WitNbtTree, |v| Some(to_wit_nbt_tree(NbtTag::Compound(v.clone()))),
        |v| match from_wit_nbt_tree(v).ok()? {
            NbtTag::Compound(compound) => Some(compound),
            _ => None,
        };
    Nbt => WitNbtTree, |v| v.root_tag.to_wit(), |v| NbtCompound::from_wit(v).map(Self::from);
    LpVector3d => String, |v| serde_json::to_string(&[v.0.x, v.0.y, v.0.z]).ok(), |v| {
        let [x, y, z] = serde_json::from_str(v).ok()?;
        Some(Self(Vector3::new(x, y, z)))
    };
    // Plugins may send plain text or a serialized component.
    TextComponent => String, |v| serde_json::to_string(v).ok(), |v| {
        let component = v.starts_with(['{', '[']).then(|| serde_json::from_str(v).ok());
        Some(component.flatten().unwrap_or_else(|| Self::text(v.clone())))
    };
}

impl<const N: usize> ToWit<Vec<i64>> for Bitset<N> {
    fn to_wit(&self) -> Option<Vec<i64>> {
        let words = (0..N.div_ceil(64)).map(|word| (self.bits >> (word * 64)) as i64);
        Some(words.collect())
    }
}

impl ToWit<String> for str {
    fn to_wit(&self) -> Option<String> {
        Some(self.to_owned())
    }
}

impl ToWit<Self> for String {
    fn to_wit(&self) -> Option<Self> {
        Some(self.clone())
    }
}

impl ToWit<String> for Cow<'_, str> {
    fn to_wit(&self) -> Option<String> {
        Some(self.to_string())
    }
}

impl<'a> FromWit<'a, Self> for String {
    fn from_wit(value: &'a Self) -> Option<Self> {
        Some(value.clone())
    }
}

impl<'a> FromWit<'a, String> for &'a str {
    fn from_wit(value: &'a String) -> Option<Self> {
        Some(value)
    }
}

impl<'a> FromWit<'a, String> for &'a String {
    fn from_wit(value: &'a String) -> Option<Self> {
        Some(value)
    }
}

impl<'a> FromWit<'a, String> for Cow<'a, str> {
    fn from_wit(value: &'a String) -> Option<Self> {
        Some(Self::Borrowed(value))
    }
}

impl<'a> FromWit<'a, String> for Box<str> {
    fn from_wit(value: &'a String) -> Option<Self> {
        Some(value.as_str().into())
    }
}

/// Lists that plugins store like packets.
impl<'a, T> FromWit<'a, Vec<T>> for &'a [T] {
    fn from_wit(value: &'a Vec<T>) -> Option<Self> {
        Some(value)
    }
}

impl ToWit<Vec<u8>> for Bytes {
    fn to_wit(&self) -> Option<Vec<u8>> {
        Some(self.to_vec())
    }
}

impl FromWit<'_, Vec<u8>> for Bytes {
    fn from_wit(value: &Vec<u8>) -> Option<Self> {
        Some(Self::copy_from_slice(value))
    }
}

impl<W, T: ToWit<W> + ?Sized> ToWit<W> for &T {
    fn to_wit(&self) -> Option<W> {
        (**self).to_wit()
    }
}

impl<W, T: ToWit<W> + ?Sized> ToWit<W> for Box<T> {
    fn to_wit(&self) -> Option<W> {
        (**self).to_wit()
    }
}

impl<'a> FromWit<'a, String> for Box<TextComponent> {
    fn from_wit(value: &'a String) -> Option<Self> {
        TextComponent::from_wit(value).map(Self::new)
    }
}

impl<'a, W, T: FromWit<'a, W>> FromWit<'a, Vec<W>> for Box<[T]> {
    fn from_wit(value: &'a Vec<W>) -> Option<Self> {
        Vec::from_wit(value).map(Vec::into_boxed_slice)
    }
}

impl<W, T: ToWit<W>> ToWit<Option<W>> for Option<T> {
    fn to_wit(&self) -> Option<Option<W>> {
        self.as_ref()
            .map_or(Some(None), |value| value.to_wit().map(Some))
    }
}

impl<'a, W, T: FromWit<'a, W>> FromWit<'a, Option<W>> for Option<T> {
    fn from_wit(value: &'a Option<W>) -> Option<Self> {
        value
            .as_ref()
            .map_or(Some(None), |value| T::from_wit(value).map(Some))
    }
}

impl<W, T: ToWit<W>> ToWit<Vec<W>> for [T] {
    fn to_wit(&self) -> Option<Vec<W>> {
        self.iter().map(T::to_wit).collect()
    }
}

impl<W, T: ToWit<W>> ToWit<Vec<W>> for Vec<T> {
    fn to_wit(&self) -> Option<Vec<W>> {
        self.as_slice().to_wit()
    }
}

impl<W, T: ToWit<W>, const N: usize> ToWit<Vec<W>> for [T; N] {
    fn to_wit(&self) -> Option<Vec<W>> {
        self.as_slice().to_wit()
    }
}

impl<'a, W, T: FromWit<'a, W>> FromWit<'a, Vec<W>> for Vec<T> {
    fn from_wit(value: &'a Vec<W>) -> Option<Self> {
        value.iter().map(T::from_wit).collect()
    }
}

impl<'a, W, T: FromWit<'a, W>, const N: usize> FromWit<'a, Vec<W>> for [T; N] {
    fn from_wit(value: &'a Vec<W>) -> Option<Self> {
        Vec::from_wit(value)?.try_into().ok()
    }
}

impl<KW: Ord, VW, K: ToWit<KW>, V: ToWit<VW>, S> ToWit<Vec<(KW, VW)>> for HashMap<K, V, S> {
    fn to_wit(&self) -> Option<Vec<(KW, VW)>> {
        let entries = self
            .iter()
            .map(|(key, value)| Some((key.to_wit()?, value.to_wit()?)));
        let mut entries: Vec<_> = entries.collect::<Option<_>>()?;
        entries.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        Some(entries)
    }
}

impl<'a, KW, VW, K, V, S> FromWit<'a, Vec<(KW, VW)>> for HashMap<K, V, S>
where
    K: FromWit<'a, KW> + Eq + Hash,
    V: FromWit<'a, VW>,
    S: BuildHasher + Default,
{
    fn from_wit(value: &'a Vec<(KW, VW)>) -> Option<Self> {
        let entries = value.iter();
        let entries = entries.map(|(key, value)| Some((K::from_wit(key)?, V::from_wit(value)?)));
        entries.collect()
    }
}

macro_rules! tuples {
    ($(($($ty:ident $wit:ident $index:tt),*))*) => {$(
        impl<$($wit,)* $($ty: ToWit<$wit>),*> ToWit<($($wit,)*)> for ($($ty,)*) {
            fn to_wit(&self) -> Option<($($wit,)*)> {
                Some(($(self.$index.to_wit()?,)*))
            }
        }
        impl<'a, $($wit,)* $($ty: FromWit<'a, $wit>),*> FromWit<'a, ($($wit,)*)> for ($($ty,)*) {
            fn from_wit(value: &'a ($($wit,)*)) -> Option<Self> {
                Some(($($ty::from_wit(&value.$index)?,)*))
            }
        }
    )*};
}
tuples! {
    (A X 0, B Y 1)
    (A X 0, B Y 1, C Z 2)
    (A X 0, B Y 1, C Z 2, D W 3)
}

impl<W, T: ToWit<W>> ToWit<W> for EnumAsStr<T> {
    fn to_wit(&self) -> Option<W> {
        self.0.to_wit()
    }
}

impl<'a, W, T: FromWit<'a, W>> FromWit<'a, W> for EnumAsStr<T> {
    fn from_wit(value: &'a W) -> Option<Self> {
        T::from_wit(value).map(Self)
    }
}

macro_rules! vectors {
    ($($ty:ty),*) => {$(
        impl ToWit<(f64, f64)> for Vector2<$ty> {
            fn to_wit(&self) -> Option<(f64, f64)> {
                Some((self.x as f64, self.y as f64))
            }
        }
        impl FromWit<'_, (f64, f64)> for Vector2<$ty> {
            fn from_wit(value: &(f64, f64)) -> Option<Self> {
                Some(Self {
                    x: value.0 as $ty,
                    y: value.1 as $ty,
                })
            }
        }
        impl ToWit<(f64, f64, f64)> for Vector3<$ty> {
            fn to_wit(&self) -> Option<(f64, f64, f64)> {
                Some((self.x as f64, self.y as f64, self.z as f64))
            }
        }
        impl FromWit<'_, (f64, f64, f64)> for Vector3<$ty> {
            fn from_wit(value: &(f64, f64, f64)) -> Option<Self> {
                Some(Self::new(value.0 as $ty, value.1 as $ty, value.2 as $ty))
            }
        }
    )*};
}
vectors!(i16, i32, f32, f64);

impl ToWit<Vec<(i32, bedrock_packets::MetadataValue)>> for SyncedActorDataList {
    fn to_wit(&self) -> Option<Vec<(i32, bedrock_packets::MetadataValue)>> {
        let entries = self.0.iter();
        // The server never creates compound tags.
        let entries = entries.filter(|(_, value)| !matches!(value, MetadataValue::CompoundTag));
        let entries = entries.map(|(key, value)| Some((key.to_wit()?, value.to_wit()?)));
        let mut entries: Vec<_> = entries.collect::<Option<_>>()?;
        entries.sort_unstable_by_key(|(key, _)| *key);
        Some(entries)
    }
}

impl FromWit<'_, Vec<(i32, bedrock_packets::MetadataValue)>> for SyncedActorDataList {
    fn from_wit(value: &Vec<(i32, bedrock_packets::MetadataValue)>) -> Option<Self> {
        HashMap::from_wit(value).map(Self)
    }
}

/// Registered sounds are sent by id, plugins always see the name.
impl ToWit<java_packets::SoundEvent> for IdOr<SoundEvent> {
    fn to_wit(&self) -> Option<java_packets::SoundEvent> {
        match self {
            Self::Id(id) => Some(java_packets::SoundEvent {
                sound_name: (*Sound::NAMES.get(usize::from(*id))?).to_owned(),
                range: None,
            }),
            Self::Value(sound) => sound.to_wit(),
        }
    }
}

impl FromWit<'_, java_packets::SoundEvent> for IdOr<SoundEvent> {
    fn from_wit(value: &java_packets::SoundEvent) -> Option<Self> {
        let name = value.sound_name.as_str();
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        let id = Sound::NAMES.iter().position(|sound| *sound == name);
        match id.and_then(|id| u16::try_from(id).ok()) {
            Some(id) if value.range.is_none() => Some(Self::Id(id)),
            _ => SoundEvent::from_wit(value).map(Self::Value),
        }
    }
}

/// WIT 0.2 has a single speed and no randomization mode.
impl ToWit<java_packets::CParticle> for CParticle<'_> {
    fn to_wit(&self) -> Option<java_packets::CParticle> {
        Some(java_packets::CParticle {
            force_spawn: self.force_spawn,
            important: self.important,
            position: self.position.to_wit()?,
            offset: self.offset.to_wit()?,
            max_speed: self.max_speed.x,
            particle_count: self.particle_count,
            particle_id: self.particle_id.0,
            data: self.data.to_wit()?,
        })
    }
}

impl<'a> FromWit<'a, java_packets::CParticle> for CParticle<'a> {
    fn from_wit(value: &'a java_packets::CParticle) -> Option<Self> {
        let speed = value.max_speed;
        Some(Self {
            force_spawn: value.force_spawn,
            important: value.important,
            position: Vector3::from_wit(&value.position)?,
            offset: Vector3::from_wit(&value.offset)?,
            max_speed: Vector3::new(speed, speed, speed),
            randomization: pumpkin_protocol::java::client::play::ParticleRandomization::default(),
            particle_count: value.particle_count,
            particle_id: VarInt(value.particle_id),
            data: &value.data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::packets::{
        clientbound_bedrock_any_to_wit, deserialize_bedrock_serverbound_packet,
        serialize_bedrock_packet,
    };
    use bedrock_packets::{ClientboundPacket, ServerboundPacket};
    use pumpkin_core::net::bedrock::BedrockClient;
    use pumpkin_protocol::bedrock::client as protocol;

    fn transfer(port: i32) -> ClientboundPacket {
        ClientboundPacket::CTransfer(bedrock_packets::CTransfer {
            server_address: "host".into(),
            server_port: port,
            reload_world: true,
            gathering: Some(bedrock_packets::GatheringJoinInfo {
                experience_id: WitUuid { high: 1, low: 2 },
                experience_name: "name".into(),
                world_id: None,
                world_name: Some("world".into()),
                creator_id: String::new(),
                target_id: None,
                scenario_id: None,
                server_id: None,
            }),
            ui_options: None,
        })
    }

    #[test]
    fn nested_types_survive_both_directions() {
        let bytes = serialize_bedrock_packet(&transfer(19132)).unwrap();

        let mut packet = protocol::CTransfer::new("host".into(), 19132, true);
        packet.gathering = Some(protocol::GatheringJoinInfo {
            experience_id: uuid::Uuid::from_u64_pair(1, 2),
            experience_name: "name".into(),
            world_name: Some("world".into()),
            ..Default::default()
        });
        let mut expected = Vec::new();
        BedrockClient::write_raw_packet(&packet, &mut expected).unwrap();
        assert_eq!(bytes, expected);

        let wit = clientbound_bedrock_any_to_wit(&packet).unwrap();
        assert_eq!(serialize_bedrock_packet(&wit).unwrap(), expected);
    }

    #[test]
    fn values_that_do_not_fit_are_refused() {
        assert!(serialize_bedrock_packet(&transfer(70_000)).is_none());
    }

    #[test]
    fn entity_data_reaches_plugins_in_order() {
        let mut actor_data = SyncedActorDataList::new();
        actor_data.set(38, MetadataValue::Float(2.0));
        actor_data.set(4, MetadataValue::String("name".into()));
        let packet = protocol::CSetActorData {
            target_runtime_id: VarULong(u64::MAX),
            actor_data,
            synced_properties: protocol::set_actor_data::PropertySyncData::default(),
            tick: VarULong(0),
        };
        let Some(ClientboundPacket::CSetActorData(data)) = clientbound_bedrock_any_to_wit(&packet)
        else {
            panic!("the packet has a conversion");
        };
        assert_eq!(data.target_runtime_id, -1);
        assert!(matches!(
            data.actor_data.as_slice(),
            [
                (4, bedrock_packets::MetadataValue::String(name)),
                (38, bedrock_packets::MetadataValue::Float(_)),
            ] if name == "name"
        ));
    }

    #[test]
    fn received_packets_reach_plugins() {
        // Interact: the inventory was opened, runtime id 5, without a position.
        let packet = deserialize_bedrock_serverbound_packet(33, &[6, 5, 0]);
        let Some(ServerboundPacket::SInteract(packet)) = packet else {
            panic!("the packet has a conversion");
        };
        assert!(matches!(
            packet.action,
            bedrock_packets::Action::OpenInventory
        ));
        assert_eq!(packet.target_runtime_id, 5);
        assert!(packet.position.is_none());
    }

    #[test]
    fn text_may_be_a_component() {
        let plain = TextComponent::from_wit(&"[x".to_owned()).unwrap();
        assert_eq!(plain.get_text(), "[x");
        let component = TextComponent::from_wit(&r#"{"text":"hi"}"#.to_owned()).unwrap();
        assert_eq!(component.get_text(), "hi");
    }
}
