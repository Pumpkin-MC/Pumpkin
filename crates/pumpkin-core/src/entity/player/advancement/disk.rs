use super::{AdvancementDataError, AdvancementProgress, CriterionProgress};
use pumpkin_data::game_version::WORLD_VERSION;
use pumpkin_util::identifier::Identifier;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use time::{OffsetDateTime, format_description::FormatItem, macros::format_description};

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Progress {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub criteria: BTreeMap<Arc<str>, Date>,
    #[serde(default = "default_done")]
    pub done: bool,
}

const fn default_done() -> bool {
    true
}

#[derive(Deserialize, Serialize)]
struct VanillaFile {
    #[serde(rename = "DataVersion")]
    data_version: i32,
    #[serde(flatten)]
    progress: BTreeMap<Identifier, Progress>,
}

#[derive(Clone, Copy)]
pub(super) struct Date(pub SystemTime);

const DATE_FORMAT: &[FormatItem<'static>] = format_description!(
    "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]"
);

impl Serialize for Date {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let nanos = match self.0.duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_nanos() as i128,
            Err(error) => -(error.duration().as_nanos() as i128),
        };
        let date =
            OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(
            &date
                .format(DATE_FORMAT)
                .map_err(serde::ser::Error::custom)?,
        )
    }
}

impl<'de> Deserialize<'de> for Date {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let seconds = OffsetDateTime::parse(&text, DATE_FORMAT)
            .map_err(serde::de::Error::custom)?
            .unix_timestamp();
        let duration = Duration::from_secs(seconds.unsigned_abs());
        let instant = if seconds < 0 {
            UNIX_EPOCH.checked_sub(duration)
        } else {
            UNIX_EPOCH.checked_add(duration)
        };
        instant
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("invalid advancement date"))
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<BTreeMap<Identifier, Progress>, AdvancementDataError> {
    let json: serde_json::Value =
        serde_json::from_slice(bytes).map_err(AdvancementDataError::Json)?;
    if json.get("DataVersion").is_some() {
        let file: VanillaFile = serde_json::from_value(json).map_err(AdvancementDataError::Json)?;
        // TODO: upgrade older files like vanilla (`DataFixTypes.ADVANCEMENTS`). Until then players
        // from an older version join without their progress, and new progress is not saved.
        if file.data_version != WORLD_VERSION {
            return Err(AdvancementDataError::Version(file.data_version));
        }
        return Ok(file.progress);
    }

    let legacy: BTreeMap<Identifier, AdvancementProgress> =
        serde_json::from_value(json).map_err(AdvancementDataError::Json)?;
    Ok(legacy
        .into_iter()
        .map(|(id, progress)| {
            let criteria = progress
                .criteria
                .into_iter()
                .filter_map(|(name, CriterionProgress(date))| date.map(|date| (name, Date(date))))
                .collect();
            (
                id,
                Progress {
                    criteria,
                    done: false,
                },
            )
        })
        .collect())
}

pub(super) fn encode(
    progress: BTreeMap<Identifier, Progress>,
) -> Result<String, AdvancementDataError> {
    serde_json::to_string_pretty(&VanillaFile {
        data_version: WORLD_VERSION,
        progress,
    })
    .map_err(AdvancementDataError::Json)
}
