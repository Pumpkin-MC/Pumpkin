use crate::args::{NotInBounds, Number, OwnedArg};
use crate::pumpkin::plugin::server::Difficulty as WitDifficulty;
use pumpkin_plugin_host::{
    command::{Arg, NotInBounds as HostNotInBounds, Number as HostNumber, SoundCategory},
    common::BlockPos,
};

pub mod executor;

impl From<pumpkin_util::Difficulty> for WitDifficulty {
    fn from(difficulty: pumpkin_util::Difficulty) -> Self {
        match difficulty {
            pumpkin_util::Difficulty::Peaceful => Self::Peaceful,
            pumpkin_util::Difficulty::Easy => Self::Easy,
            pumpkin_util::Difficulty::Normal => Self::Normal,
            pumpkin_util::Difficulty::Hard => Self::Hard,
        }
    }
}

impl From<WitDifficulty> for pumpkin_util::Difficulty {
    fn from(difficulty: WitDifficulty) -> Self {
        match difficulty {
            WitDifficulty::Peaceful => Self::Peaceful,
            WitDifficulty::Easy => Self::Easy,
            WitDifficulty::Normal => Self::Normal,
            WitDifficulty::Hard => Self::Hard,
        }
    }
}

pub(crate) fn owned_arg_to_host(owned_arg: OwnedArg) -> Arg {
    match owned_arg {
        OwnedArg::Simple(s) => Arg::Simple(s),
        OwnedArg::Msg(s) => Arg::Msg(s),
        OwnedArg::Bool(b) => Arg::Bool(b),
        OwnedArg::Item(s) => Arg::Item(s),
        OwnedArg::ItemPredicate(s) => Arg::ItemPredicate(s),
        OwnedArg::ResourceLocation(s) => Arg::ResourceLocation(s),
        OwnedArg::Block(s) => Arg::Block(s),
        OwnedArg::BlockPredicate(s) => Arg::BlockPredicate(s),
        OwnedArg::Time(t) => Arg::Time(t),
        OwnedArg::Num(n) => {
            let convert_num = |n: Number| match n {
                Number::F64(v) => HostNumber::Float64(v),
                Number::F32(v) => HostNumber::Float32(v),
                Number::I32(v) => HostNumber::Int32(v),
                Number::I64(v) => HostNumber::Int64(v),
            };
            Arg::Num(n.map(convert_num).map_err(|e| match e {
                NotInBounds::LowerBound(a, b) => {
                    HostNotInBounds::LowerBound((convert_num(a), convert_num(b)))
                }
                NotInBounds::UpperBound(a, b) => {
                    HostNotInBounds::UpperBound((convert_num(a), convert_num(b)))
                }
            }))
        }
        OwnedArg::BlockPos(p) => Arg::BlockPos(BlockPos {
            x: p.0.x,
            y: p.0.y,
            z: p.0.z,
        }),
        OwnedArg::Pos3D(v) => Arg::Pos3d((v.x, v.y, v.z)),
        OwnedArg::Pos2D(v) => Arg::Pos2d((v.x, v.y)),
        OwnedArg::Rotation(a, b, c, d) => Arg::Rotation((a, b, c, d)),
        OwnedArg::GameMode(g) => Arg::Gamemode(g),
        OwnedArg::Difficulty(d) => Arg::Difficulty(d),
        OwnedArg::Players(players) => Arg::Players(players),
        OwnedArg::Particle(p) => Arg::Particle(format!("{p:?}")),
        OwnedArg::TextComponent(t) => Arg::TextComponent(t),
        OwnedArg::BossbarColor(c) => Arg::BossbarColor(c.into()),
        OwnedArg::BossbarStyle(s) => Arg::BossbarStyle(s.into()),
        OwnedArg::SoundCategory(s) => Arg::SoundCategory(match s {
            pumpkin_data::sound::SoundCategory::Master | pumpkin_data::sound::SoundCategory::Ui => {
                SoundCategory::Master
            }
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
        OwnedArg::DamageType(d) => Arg::DamageType(d.message_id.to_string()),
        OwnedArg::Effect(e) => Arg::Effect(e.minecraft_name.to_string()),
        OwnedArg::Enchantment(e) => Arg::Enchantment(e.name.to_string()),
        OwnedArg::Advancement(a) => Arg::Advancement(a.to_string()),
        OwnedArg::EntityAnchor(a) => Arg::EntityAnchor(a.into()),
        // These types don't have direct WIT resource mappings yet
        OwnedArg::Entities(_) | OwnedArg::Entity(_) | OwnedArg::GameProfiles(_) => {
            Arg::Simple(String::new())
        }
    }
}
