use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader},
    path::Path,
    sync::atomic::Ordering,
    time::{SystemTime, UNIX_EPOCH},
};

use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_nbt::{
    Nbt, NbtCompound,
    deserializer::{NbtReadHelperJava, NbtStreamReader},
    nbt_compress::{MAX_COMPOUND_BYTES, read_gzip_compound_tag, write_gzip_compound_tag},
    tag::NbtTag,
};
use pumpkin_protocol::{NumberFormat, java::client::play::RenderType};
use pumpkin_util::text::{TextComponent, color::NamedColor, style::Style};
use pumpkin_world::world_info::{
    MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, data_files::minecraft_data_dir,
};
use tracing::warn;

use super::{
    CollisionRule, DISPLAY_SLOTS, NameTagVisibility, NoTarget, ObjectiveCriterion, Scoreboard,
    ScoreboardObjective, ScoreboardScore, Team,
};

const SCOREBOARD_FILE: &str = "scoreboard.dat";

impl Scoreboard {
    pub(crate) fn load(folder: &Path) -> io::Result<Self> {
        let path = minecraft_data_dir(folder).join(SCOREBOARD_FILE);
        let Some(root) = read_file(&path)? else {
            return Ok(Self::default());
        };
        let data = saved_data(&root)?;
        let board = Self::unpack(data);
        // Unsupported components and criteria can be lost even when the NBT parses.
        if board.pack() != *data {
            board.preserve_original.store(true, Ordering::Relaxed);
        }
        Ok(board)
    }

    /// Loads the scoreboard. A file that can't be read is moved aside, so saving the new
    /// scoreboard doesn't destroy it.
    pub(crate) fn load_or_set_aside(folder: &Path) -> Self {
        Self::load(folder).unwrap_or_else(|error| {
            warn!("Failed to load scoreboard: {error}");
            let board = Self::default();
            board.unread_file.store(true, Ordering::Relaxed);
            if let Err(error) = board.set_unread_file_aside(folder) {
                warn!("{error}");
            }
            board
        })
    }

    /// Moves a file that couldn't be loaded out of the way. Fails if it's still in the way, even
    /// when it has become readable, because it was never loaded.
    fn set_unread_file_aside(&self, folder: &Path) -> io::Result<()> {
        if !self.unread_file.load(Ordering::Relaxed) {
            return Ok(());
        }
        let path = minecraft_data_dir(folder).join(SCOREBOARD_FILE);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let aside = path.with_extension(format!("dat_unreadable_{timestamp}"));
        match fs::rename(&path, &aside) {
            Ok(()) => warn!("Moved the unreadable scoreboard to {}", aside.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("Failed to move the unreadable scoreboard: {error}"),
                ));
            }
        }
        self.unread_file.store(false, Ordering::Relaxed);
        Ok(())
    }

    pub(in crate::world) fn save(&self, folder: &Path) -> io::Result<()> {
        self.set_unread_file_aside(folder)?;
        let directory = minecraft_data_dir(folder);
        let path = directory.join(SCOREBOARD_FILE);
        let data = self.pack();
        let mut root = match read_file(&path)? {
            Some(root) => {
                if *saved_data(&root)? == data {
                    return Ok(());
                }
                root
            }
            None if data.is_empty() => return Ok(()),
            None => NbtCompound::new(),
        };
        root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
        root.put_compound("data", data);

        fs::create_dir_all(directory)?;
        let temporary = path.with_extension("dat.tmp");
        let mut file = File::create(&temporary)?;
        write_gzip_compound_tag(root, &mut file).map_err(io::Error::other)?;
        file.sync_all()?;
        drop(file);
        if self.preserve_original.load(Ordering::Relaxed) && path.try_exists()? {
            let backup = path.with_extension(format!("dat_original_{}", uuid::Uuid::new_v4()));
            let mut original = File::open(&path)?;
            let mut copy = File::create_new(&backup)?;
            io::copy(&mut original, &mut copy)?;
            copy.sync_all()?;
            self.preserve_original.store(false, Ordering::Relaxed);
            warn!(
                "Saved the original scoreboard to {} before conversion",
                backup.display()
            );
        }
        fs::rename(temporary, path)
    }

    fn unpack(data: &NbtCompound) -> Self {
        let mut board = Self::default();
        for objective in entries(data, "Objectives").filter_map(ScoreboardObjective::from_nbt) {
            board.insert_objective(objective);
        }
        for score in entries(data, "PlayerScores").filter_map(ScoreboardScore::from_nbt) {
            if board.objectives.contains_key(&score.objective_name) {
                board.insert_score(score);
            }
        }
        if let Some(slots) = data.get_compound("DisplaySlots") {
            for &(name, slot) in DISPLAY_SLOTS {
                if let Some(objective) = slots.get_string(name)
                    && board.objectives.contains_key(objective)
                {
                    board.display_slots.insert(slot, objective.to_owned());
                }
            }
        }
        for mut team in entries(data, "Teams").filter_map(Team::from_nbt) {
            let players = std::mem::take(&mut team.players);
            let name = team.name.clone();
            board.insert_team(team);
            for player in players {
                board.add_player_to_team(&NoTarget, &name, player);
            }
        }
        board
    }

    fn pack(&self) -> NbtCompound {
        let mut data = NbtCompound::new();
        let mut objectives: Vec<_> = self.objectives.values().collect();
        objectives.sort_unstable_by_key(|objective| &objective.name);
        put_entries(
            &mut data,
            "Objectives",
            objectives.into_iter().map(ScoreboardObjective::to_nbt),
        );

        let mut scores: Vec<_> = self
            .scores
            .values()
            .flat_map(|scores| scores.values())
            .collect();
        scores.sort_unstable_by_key(|score| (&score.entity_name, &score.objective_name));
        put_entries(
            &mut data,
            "PlayerScores",
            scores.into_iter().map(ScoreboardScore::to_nbt),
        );

        let mut slots = NbtCompound::new();
        for &(name, slot) in DISPLAY_SLOTS {
            if let Some(objective) = self.get_display_objective(slot)
                && self.objectives.contains_key(objective)
            {
                slots.put_string(name, objective.to_owned());
            }
        }
        if !slots.is_empty() {
            data.put_compound("DisplaySlots", slots);
        }

        let mut teams: Vec<_> = self.teams.values().collect();
        teams.sort_unstable_by_key(|team| &team.name);
        put_entries(&mut data, "Teams", teams.into_iter().map(Team::to_nbt));
        data
    }
}

fn read_file(path: &Path) -> io::Result<Option<NbtCompound>> {
    let mut file = match File::open(path) {
        Ok(file) => BufReader::new(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if file.fill_buf()?.starts_with(&[0x1f, 0x8b]) {
        read_gzip_compound_tag(file)
    } else {
        if file.get_ref().metadata()?.len() > MAX_COMPOUND_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Scoreboard exceeds the NBT size limit",
            ));
        }
        Nbt::read(&mut NbtReadHelperJava::new(NbtStreamReader(file))).map(|nbt| nbt.root_tag)
    }
    .map(Some)
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn saved_data(root: &NbtCompound) -> io::Result<&NbtCompound> {
    root.get_compound("data")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing scoreboard data"))
}

fn entries<'a>(data: &'a NbtCompound, key: &str) -> impl Iterator<Item = &'a NbtCompound> {
    data.get_list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(NbtTag::extract_compound)
}

fn put_entries(data: &mut NbtCompound, key: &str, entries: impl Iterator<Item = NbtCompound>) {
    let list: Vec<_> = entries.map(NbtTag::Compound).collect();
    if !list.is_empty() {
        data.put_list(key, list);
    }
}

fn put_component(data: &mut NbtCompound, key: &str, component: &TextComponent) {
    data.put(key, component.to_nbt_tag_for_version(&CURRENT_MC_VERSION));
}

fn read_format(data: &NbtCompound) -> Option<NumberFormat> {
    let format = data.get("format")?;
    let tag = format.extract_compound()?;
    let kind = tag.get_string("type")?;
    match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "blank" => Some(NumberFormat::Blank),
        "styled" => Style::from_nbt(format).ok().map(NumberFormat::Styled),
        "fixed" => Some(NumberFormat::Fixed(TextComponent::from_nbt(
            tag.get("value")?,
        ))),
        _ => None,
    }
}

fn put_format(data: &mut NbtCompound, format: &NumberFormat) {
    let (kind, mut tag) = match format {
        NumberFormat::Blank => ("minecraft:blank", NbtCompound::new()),
        NumberFormat::Styled(style) => ("minecraft:styled", style.to_nbt_compound()),
        NumberFormat::Fixed(text) => {
            let mut tag = NbtCompound::new();
            put_component(&mut tag, "value", text);
            ("minecraft:fixed", tag)
        }
    };
    tag.put_string("type", kind.to_owned());
    data.put_compound("format", tag);
}

impl ScoreboardObjective {
    fn from_nbt(data: &NbtCompound) -> Option<Self> {
        let mut objective = Self::new(
            data.get_string("Name")?,
            TextComponent::from_nbt(data.get("DisplayName")?),
            match data.get_string("RenderType") {
                Some("hearts") => RenderType::Hearts,
                _ => RenderType::Integer,
            },
            read_format(data),
            match data.get_string("CriteriaName") {
                Some(name) => ObjectiveCriterion::parse(name)?,
                None => ObjectiveCriterion::Dummy,
            },
        );
        objective.display_auto_update =
            data.get_numeric_byte("display_auto_update").unwrap_or(0) != 0;
        Some(objective)
    }

    fn to_nbt(&self) -> NbtCompound {
        let mut data = NbtCompound::new();
        data.put_string("Name", self.name.clone());
        put_component(&mut data, "DisplayName", &self.display_name);
        if self.criterion != ObjectiveCriterion::Dummy {
            data.put_string("CriteriaName", self.criterion.to_string());
        }
        if self.render_type == RenderType::Hearts {
            data.put_string("RenderType", "hearts".to_owned());
        }
        if self.display_auto_update {
            data.put_bool("display_auto_update", true);
        }
        if let Some(format) = &self.number_format {
            put_format(&mut data, format);
        }
        data
    }
}

impl ScoreboardScore {
    fn from_nbt(data: &NbtCompound) -> Option<Self> {
        let mut score = Self::new(
            data.get_string("Name")?,
            data.get_string("Objective")?,
            data.get_numeric_int("Score").unwrap_or_default().into(),
            data.get("display").map(TextComponent::from_nbt),
            read_format(data),
        );
        score.locked = data.get_numeric_byte("Locked").unwrap_or(0) != 0;
        Some(score)
    }

    fn to_nbt(&self) -> NbtCompound {
        let mut data = NbtCompound::new();
        data.put_string("Name", self.entity_name.clone());
        data.put_string("Objective", self.objective_name.clone());
        if self.value.0 != 0 {
            data.put_int("Score", self.value.0);
        }
        if self.locked {
            data.put_bool("Locked", true);
        }
        if let Some(display) = &self.display_name {
            put_component(&mut data, "display", display);
        }
        if let Some(format) = &self.number_format {
            put_format(&mut data, format);
        }
        data
    }
}

impl CollisionRule {
    fn from_saved_name(name: &str) -> Self {
        match name {
            "never" => Self::Never,
            "pushOtherTeams" => Self::PushOtherTeams,
            "pushOwnTeam" => Self::PushOwnTeam,
            _ => Self::Always,
        }
    }
}

impl Team {
    fn from_nbt(data: &NbtCompound) -> Option<Self> {
        let name = data.get_string("Name")?.to_owned();
        let mut options = 0;
        if data.get_numeric_byte("AllowFriendlyFire").unwrap_or(1) != 0 {
            options |= Self::ALLOW_FRIENDLY_FIRE;
        }
        if data.get_numeric_byte("SeeFriendlyInvisibles").unwrap_or(1) != 0 {
            options |= Self::SEE_FRIENDLY_INVISIBLES;
        }
        Some(Self {
            display_name: data.get("DisplayName").map_or_else(
                || TextComponent::text(name.clone()),
                TextComponent::from_nbt,
            ),
            name,
            options,
            nametag_visibility: NameTagVisibility::from_name(
                data.get_string("NameTagVisibility").unwrap_or_default(),
            ),
            death_message_visibility: NameTagVisibility::from_name(
                data.get_string("DeathMessageVisibility")
                    .unwrap_or_default(),
            ),
            collision_rule: CollisionRule::from_saved_name(
                data.get_string("CollisionRule").unwrap_or_default(),
            ),
            color: data
                .get_string("TeamColor")
                .and_then(|color| NamedColor::try_from(color).ok()),
            player_prefix: data
                .get("MemberNamePrefix")
                .map_or_else(TextComponent::empty, TextComponent::from_nbt),
            player_suffix: data
                .get("MemberNameSuffix")
                .map_or_else(TextComponent::empty, TextComponent::from_nbt),
            players: data
                .get_list("Players")
                .unwrap_or_default()
                .iter()
                .filter_map(NbtTag::extract_string)
                .map(str::to_owned)
                .collect(),
        })
    }

    fn to_nbt(&self) -> NbtCompound {
        let mut data = NbtCompound::new();
        data.put_string("Name", self.name.clone());
        put_component(&mut data, "DisplayName", &self.display_name);
        if let Some(color) = self.color {
            data.put_string("TeamColor", color.name().to_owned());
        }
        if !self.is_allow_friendly_fire() {
            data.put_bool("AllowFriendlyFire", false);
        }
        if !self.can_see_friendly_invisibles() {
            data.put_bool("SeeFriendlyInvisibles", false);
        }
        put_component(&mut data, "MemberNamePrefix", &self.player_prefix);
        put_component(&mut data, "MemberNameSuffix", &self.player_suffix);
        if self.nametag_visibility != NameTagVisibility::Always {
            data.put_string(
                "NameTagVisibility",
                self.nametag_visibility.to_str().to_owned(),
            );
        }
        if self.death_message_visibility != NameTagVisibility::Always {
            data.put_string(
                "DeathMessageVisibility",
                self.death_message_visibility.to_str().to_owned(),
            );
        }
        if self.collision_rule != CollisionRule::Always {
            data.put_string("CollisionRule", self.collision_rule.to_str().to_owned());
        }
        if !self.players.is_empty() {
            data.put_list(
                "Players",
                self.players
                    .iter()
                    .map(|name| NbtTag::String(name.clone().into_boxed_str()))
                    .collect(),
            );
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_command::{snbt::SnbtParser, string_reader::StringReader};

    #[test]
    fn vanilla_scoreboard_survives_a_score_change_and_restart()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let directory = minecraft_data_dir(folder.path());
        fs::create_dir_all(&directory)?;
        let source = r#"{
            DataVersion:5136,
            data:{
                Objectives:[
                    {Name:"points",DisplayName:"Vanilla points",display_auto_update:true,
                     format:{type:"minecraft:styled",color:"green",bold:true}},
                    {Name:"gate",DisplayName:"gate",CriteriaName:"trigger"}
                ],
                PlayerScores:[
                    {Name:"Alice",Objective:"points",Score:42,Locked:true,display:"Vanilla Alice",
                     format:{type:"minecraft:fixed",value:"forty-two"}},
                    {Name:"Alice",Objective:"gate"}
                ],
                DisplaySlots:{sidebar:"points"},
                Teams:[{Name:"red",DeathMessageVisibility:"hideForOtherTeams",Players:["Alice"]}]
            }
        }"#;
        let root = SnbtParser::parse_for_commands(&mut StringReader::new(source))
            .map_err(|error| format!("{error:?}"))?
            .extract_compound()
            .cloned()
            .ok_or("expected a saved data compound")?;
        write_gzip_compound_tag(root, File::create(directory.join(SCOREBOARD_FILE))?)?;

        let mut scoreboard = Scoreboard::load(folder.path())?;
        scoreboard.set_score_value(&NoTarget, "Alice", "points", 43);
        scoreboard.save(folder.path())?;

        let scoreboard = Scoreboard::load(folder.path())?;
        let objective = scoreboard
            .get_objective("points")
            .ok_or("missing objective")?;
        let score = scoreboard
            .get_score("Alice", "points")
            .ok_or("missing score")?;
        let gate = scoreboard
            .get_score("Alice", "gate")
            .ok_or("missing trigger")?;
        let team = scoreboard
            .get_entity_team("Alice")
            .ok_or("missing team membership")?;
        assert!(objective.display_auto_update);
        assert_eq!(
            objective.number_format,
            Some(NumberFormat::Styled(
                Style::default().color_named(NamedColor::Green).bold()
            ))
        );
        assert_eq!(score.value.0, 43);
        assert_eq!(
            score.display_name,
            Some(TextComponent::text("Vanilla Alice"))
        );
        assert_eq!(
            score.number_format,
            Some(NumberFormat::Fixed(TextComponent::text("forty-two")))
        );
        assert!(!gate.locked);
        assert_eq!(
            team.death_message_visibility,
            NameTagVisibility::HideForOtherTeams
        );
        assert_eq!(team.color, None);
        assert_eq!(
            scoreboard
                .get_display_objective(pumpkin_data::scoreboard::ScoreboardDisplaySlot::Sidebar),
            Some("points")
        );
        Ok(())
    }

    #[test]
    fn conversion_keeps_the_original_before_dropping_unknown_criteria()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let directory = minecraft_data_dir(folder.path());
        fs::create_dir_all(&directory)?;
        let path = directory.join(SCOREBOARD_FILE);
        let mut objective = NbtCompound::new();
        objective.put_string("Name", "unknown".into());
        objective.put_string("DisplayName", "Unknown".into());
        objective.put_string("CriteriaName", "mod:unknown".into());
        let mut data = NbtCompound::new();
        data.put_list("Objectives", vec![NbtTag::Compound(objective)]);
        let mut root = NbtCompound::new();
        root.put_compound("data", data);
        let original = Nbt::from(root).try_write()?;
        fs::write(&path, &original)?;

        let board = Scoreboard::load(folder.path())?;
        board.save(folder.path())?;
        assert!(
            fs::read_dir(directory)?
                .filter_map(Result::ok)
                .any(|entry| {
                    entry.path() != path
                        && fs::read(entry.path()).is_ok_and(|bytes| bytes == original)
                })
        );
        Ok(())
    }

    /// The file could be read again by the next autosave, but its scores were never loaded.
    #[test]
    #[expect(clippy::redundant_clone, reason = "worlds save a snapshot")]
    fn saving_keeps_a_file_that_could_not_be_loaded() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let directory = minecraft_data_dir(folder.path());
        fs::create_dir_all(&directory)?;
        let path = directory.join(SCOREBOARD_FILE);
        fs::write(&path, "not a scoreboard")?;
        let board = Scoreboard::load_or_set_aside(folder.path());
        assert!(!path.exists());

        // As if moving it had failed, and the file had recovered since.
        fs::write(&path, "original")?;
        board.unread_file.store(true, Ordering::Relaxed);
        board.clone().save(folder.path())?;
        let kept = fs::read_dir(&directory)?
            .filter_map(|entry| fs::read(entry.ok()?.path()).ok())
            .any(|content| content == b"original");
        assert!(kept);
        assert!(!board.unread_file.load(Ordering::Relaxed));
        Ok(())
    }
}
