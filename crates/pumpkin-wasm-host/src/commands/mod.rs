use crate::args::{NotInBounds, Number, OwnedArg};
use pumpkin_plugin_host::command::{
    Arg, NotInBounds as HostNotInBounds, Number as HostNumber, SoundCategory,
};

pub mod executor;

impl From<Number> for HostNumber {
    fn from(n: Number) -> Self {
        match n {
            Number::F64(v) => Self::Float64(v),
            Number::F32(v) => Self::Float32(v),
            Number::I32(v) => Self::Int32(v),
            Number::I64(v) => Self::Int64(v),
        }
    }
}

impl From<NotInBounds> for HostNotInBounds {
    fn from(error: NotInBounds) -> Self {
        match error {
            NotInBounds::LowerBound(a, b) => Self::LowerBound((a.into(), b.into())),
            NotInBounds::UpperBound(a, b) => Self::UpperBound((a.into(), b.into())),
        }
    }
}

impl From<OwnedArg> for Arg {
    fn from(owned_arg: OwnedArg) -> Self {
        match owned_arg {
            OwnedArg::Simple(s) => Self::Simple(s),
            OwnedArg::Msg(s) => Self::Msg(s),
            OwnedArg::Bool(b) => Self::Bool(b),
            OwnedArg::Item(s) => Self::Item(s),
            OwnedArg::ItemPredicate(s) => Self::ItemPredicate(s),
            OwnedArg::ResourceLocation(s) => Self::ResourceLocation(s),
            OwnedArg::Block(s) => Self::Block(s),
            OwnedArg::BlockPredicate(s) => Self::BlockPredicate(s),
            OwnedArg::Time(t) => Self::Time(t),
            OwnedArg::Num(n) => Self::Num(n.map(Into::into).map_err(Into::into)),
            OwnedArg::BlockPos(p) => Self::BlockPos(p.into()),
            OwnedArg::Pos3D(v) => Self::Pos3d(v.into()),
            OwnedArg::Pos2D(v) => Self::Pos2d((v.x, v.y)),
            OwnedArg::Rotation(a, b, c, d) => Self::Rotation((a, b, c, d)),
            OwnedArg::GameMode(g) => Self::Gamemode(g),
            OwnedArg::Difficulty(d) => Self::Difficulty(d),
            OwnedArg::Players(players) => Self::Players(players),
            OwnedArg::Particle(p) => Self::Particle(format!("{p:?}")),
            OwnedArg::TextComponent(t) => Self::TextComponent(t),
            OwnedArg::BossbarColor(c) => Self::BossbarColor(c.into()),
            OwnedArg::BossbarStyle(s) => Self::BossbarStyle(s.into()),
            OwnedArg::SoundCategory(s) => Self::SoundCategory(match s {
                pumpkin_data::sound::SoundCategory::Master
                | pumpkin_data::sound::SoundCategory::Ui => SoundCategory::Master,
                pumpkin_data::sound::SoundCategory::Music => SoundCategory::Music,
                pumpkin_data::sound::SoundCategory::Records => SoundCategory::Records,
                pumpkin_data::sound::SoundCategory::Weather => SoundCategory::Weather,
                pumpkin_data::sound::SoundCategory::Blocks => SoundCategory::Blocks,
                pumpkin_data::sound::SoundCategory::Hostile => SoundCategory::Hostile,
                pumpkin_data::sound::SoundCategory::Neutral => SoundCategory::Neutral,
                pumpkin_data::sound::SoundCategory::Players => SoundCategory::Players,
                pumpkin_data::sound::SoundCategory::Ambient => SoundCategory::Ambient,
                pumpkin_data::sound::SoundCategory::Voice => SoundCategory::Voice,
            }),
            OwnedArg::DamageType(d) => Self::DamageType(d.message_id.to_string()),
            OwnedArg::Effect(e) => Self::Effect(e.minecraft_name.to_string()),
            OwnedArg::Enchantment(e) => Self::Enchantment(e.name.to_string()),
            OwnedArg::Advancement(a) => Self::Advancement(a.to_string()),
            OwnedArg::EntityAnchor(a) => Self::EntityAnchor(a.into()),
            // These types don't have direct WIT resource mappings yet
            OwnedArg::Entities(_) | OwnedArg::Entity(_) | OwnedArg::GameProfiles(_) => {
                Self::Simple(String::new())
            }
        }
    }
}
