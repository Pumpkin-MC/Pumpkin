use std::fmt::{self, Display};

use pumpkin_data::{
    Block, BlockId,
    entity::EntityType,
    item::Item,
    statistic::{CustomStatistic, StatisticCategory},
};
use pumpkin_protocol::java::client::play::RenderType;
use pumpkin_util::text::color::NamedColor;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectiveCriterion {
    Dummy,
    Trigger,
    DeathCount,
    PlayerKillCount,
    TotalKillCount,
    Health,
    Food,
    Air,
    Armor,
    Experience,
    Level,
    TeamKill(NamedColor),
    KilledByTeam(NamedColor),
    Statistic(StatisticCategory, i32),
}

impl Display for ObjectiveCriterion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::TeamKill(color) => write!(f, "teamkill.{color}"),
            Self::KilledByTeam(color) => write!(f, "killedByTeam.{color}"),
            Self::Statistic(category, id) => {
                let key = StatisticCategory::REGISTRY_KEYS[category as usize];
                let path = statistic_path(category, id).ok_or(fmt::Error)?;
                write!(f, "minecraft.{key}:minecraft.{path}")
            }
            builtin => {
                let (name, _) = Self::BUILTIN_NAMES
                    .iter()
                    .find(|(_, criterion)| *criterion == builtin)
                    .ok_or(fmt::Error)?;
                f.write_str(name)
            }
        }
    }
}

/// The registry path of the block, item, entity or custom statistic behind a criterion.
fn statistic_path(category: StatisticCategory, id: i32) -> Option<&'static str> {
    let raw = u16::try_from(id).ok()?;
    match category {
        StatisticCategory::Mined => BlockId::new(raw).map(|id| Block::from_id(id).name),
        StatisticCategory::Killed | StatisticCategory::KilledBy => {
            EntityType::from_raw(raw).map(|entity| entity.resource_name)
        }
        StatisticCategory::Custom => CustomStatistic::REGISTRY_KEYS
            .iter()
            .find(|key| {
                CustomStatistic::from_registry_key(key).is_some_and(|stat| stat as i32 == id)
            })
            .copied(),
        _ => Item::from_id(raw).map(|item| item.registry_key),
    }
}

impl ObjectiveCriterion {
    pub(crate) const BUILTIN_NAMES: &[(&str, Self)] = &[
        ("dummy", Self::Dummy),
        ("trigger", Self::Trigger),
        ("deathCount", Self::DeathCount),
        ("playerKillCount", Self::PlayerKillCount),
        ("totalKillCount", Self::TotalKillCount),
        ("health", Self::Health),
        ("food", Self::Food),
        ("air", Self::Air),
        ("armor", Self::Armor),
        ("xp", Self::Experience),
        ("level", Self::Level),
    ];

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        if let Some((_, criterion)) = Self::BUILTIN_NAMES.iter().find(|(id, _)| *id == name) {
            return Some(*criterion);
        }
        if let Some(color) = name.strip_prefix("teamkill.") {
            return Some(Self::TeamKill(NamedColor::try_from(color).ok()?));
        }
        if let Some(color) = name.strip_prefix("killedByTeam.") {
            return Some(Self::KilledByTeam(NamedColor::try_from(color).ok()?));
        }
        let (category, value) = name.split_once(':')?;
        let category = StatisticCategory::from_registry_key(vanilla_path(category)?)?;
        let value = vanilla_path(value)?;
        let id = match category {
            StatisticCategory::Mined => i32::from(Block::from_registry_key(value)?.id.as_u16()),
            StatisticCategory::Killed | StatisticCategory::KilledBy => {
                i32::from(EntityType::from_name(value)?.id)
            }
            StatisticCategory::Custom => CustomStatistic::from_registry_key(value)? as i32,
            _ => i32::from(Item::from_registry_key(value)?.id),
        };
        Some(Self::Statistic(category, id))
    }

    /// Whether a statistic criterion names a registered block, item, entity or custom statistic.
    pub(crate) fn is_known(self) -> bool {
        match self {
            Self::Statistic(category, id) => statistic_path(category, id).is_some(),
            _ => true,
        }
    }

    pub(crate) const fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::Health | Self::Food | Self::Air | Self::Armor | Self::Experience | Self::Level
        )
    }

    pub(crate) const fn default_render_type(self) -> RenderType {
        match self {
            Self::Health => RenderType::Hearts,
            _ => RenderType::Integer,
        }
    }

    pub(crate) fn statistic_paths(
        category: StatisticCategory,
    ) -> Box<dyn Iterator<Item = &'static str>> {
        match category {
            StatisticCategory::Mined => Box::new(
                (0..BlockId::COUNT)
                    .filter_map(BlockId::new)
                    .map(|id| Block::from_id(id).name),
            ),
            StatisticCategory::Killed | StatisticCategory::KilledBy => {
                Box::new(EntityType::ALL.iter().map(|entity| entity.resource_name))
            }
            StatisticCategory::Custom => Box::new(CustomStatistic::REGISTRY_KEYS.iter().copied()),
            _ => Box::new((0..).map_while(Item::from_id).map(|item| item.registry_key)),
        }
    }
}

/// Statistic criteria use a dot between the namespace and path.
fn vanilla_path(name: &str) -> Option<&str> {
    if name.contains(':') {
        return None;
    }
    match name.split_once('.') {
        Some(("minecraft" | "", value)) => Some(value),
        Some(_) => None,
        None => Some(name),
    }
}
