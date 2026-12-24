//! Collective 8.87, the library of Serilum's mods, which the host provides natively for the
//! pinned JAR: its `DuskConfig` files (load, correction and save, each mod's enable switch and
//! Collective's list of disabled mods with its cache), the API First Join Message calls, the
//! `ServerEntityEvents.ENTITY_LOAD` of a joining player and the `/collective` command.
//! Collective's mixins only fire its own events for Serilum mods, which the profile checks are
//! the ones it serves; its update checker and translation downloads go to the network, which
//! the host does not do. Collective's texts are read from its JAR.

use super::{CODE, MODULE, Object, Target, add, argument, constant, invoke, warn};
use pumpkin_core::{
    command::{
        argument_builder::{ArgumentBuilder, argument as argument_node, command, literal},
        argument_types::core::string::StringArgumentType,
        context::{command_context::CommandContext, command_source::CommandSource},
        node::{
            CommandExecutor, CommandExecutorResult, Requirement, detached::CommandDetachedNode,
        },
    },
    entity::{EntityBase, player::Player},
};
use pumpkin_hybrid_compat::aot::{
    dusk_config::{self, Entry as Spec, Value},
    general_runtime::{read_string, string},
};
use pumpkin_util::text::{TextComponent, color::NamedColor};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

const CONFIG: &str = "com/natamus/collective_common_fabric/config/CollectiveConfigHandler";
const FILE: &str = "com/natamus/collective_common_fabric/config/DuskConfigFile";
const MOD: &str = "com/natamus/collective_common_fabric/config/DuskConfigMod";
/// `Double.MIN_NORMAL`, an entry's `min` when it has no range.
const MIN_NORMAL: f64 = f64::from_bits(0x0010_0000_0000_0000);

/// An entry of a mod's config and its value now.
struct Entry {
    spec: Spec,
    value: Value,
    /// The `Enable <name>` entry Collective adds in front of a mod's own.
    enable: bool,
}

impl Entry {
    fn is_number(&self) -> bool {
        matches!(self.spec.default, Value::Int(_))
    }

    fn has_range(&self) -> bool {
        self.is_number() && self.spec.min != MIN_NORMAL
    }

    /// `getComment`: the description, then the range and the options.
    fn comment(&self) -> String {
        let mut parts = self.spec.description.clone();
        if self.has_range() {
            parts.push(format!(
                "min: {}, max: {}",
                grouped(self.spec.min),
                grouped(self.spec.max)
            ));
        }
        if !self.spec.options.is_empty() {
            parts.push(format!("options: {}", self.spec.options.join(", ")));
        }
        parts.join(" ")
    }

    fn valid(&self, number: f64) -> bool {
        number.is_finite()
            && (!self.has_range() || (number >= self.spec.min && number <= self.spec.max))
    }

    /// `DuskConfigFile.readValue`, with Gson's adapters for the field's type.
    fn read(&mut self, value: &Json) -> bool {
        if !self.spec.options.is_empty() {
            let Some(option) = self.find_option(&value.value_string()) else {
                return false;
            };
            self.value = Value::Text(option);
            return true;
        }
        let read = match (&self.spec.default, value) {
            (_, Json::Null) => return false,
            (Value::Boolean(_), Json::Bool(bit)) => Value::Boolean(*bit),
            // Gson's boolean adapter reads a string with `Boolean.parseBoolean`.
            (Value::Boolean(_), Json::Text(text)) => {
                Value::Boolean(text.eq_ignore_ascii_case("true"))
            }
            (Value::Int(_), Json::Number(literal)) => match int_value(literal) {
                Some(number) => Value::Int(number),
                None => return false,
            },
            (Value::Int(_), Json::Text(text)) => match text.parse::<i32>() {
                Ok(number) => Value::Int(number),
                Err(_) => return false,
            },
            (Value::Text(_), Json::Bool(bit)) => Value::Text(bit.to_string()),
            (Value::Text(_), Json::Number(literal) | Json::Text(literal)) => {
                Value::Text(literal.clone())
            }
            _ => return false,
        };
        if let Value::Int(number) = read
            && !self.valid(f64::from(number))
        {
            return false;
        }
        self.value = match read {
            // `setIdList(getIdList())`: an id list keeps its trimmed, non-blank entries.
            Value::Text(text) if !self.spec.registry.is_empty() => {
                Value::Text(split_list(&text).join(","))
            }
            other => other,
        };
        true
    }

    fn find_option(&self, raw: &str) -> Option<String> {
        self.spec
            .options
            .iter()
            .find(|option| option.eq_ignore_ascii_case(raw.trim()))
            .cloned()
    }

    /// `getText`: `String.valueOf` of the value.
    fn text(&self) -> String {
        text_of(&self.value)
    }

    /// `setValueFromText`, from the `/collective config … set` command.
    fn set_from_text(&mut self, text: &str) -> bool {
        match self.spec.default {
            Value::Boolean(_) => {
                if !text.eq_ignore_ascii_case("true") && !text.eq_ignore_ascii_case("false") {
                    return false;
                }
                self.value = Value::Boolean(text.eq_ignore_ascii_case("true"));
            }
            _ if !self.spec.options.is_empty() => {
                let Some(option) = self.find_option(text) else {
                    return false;
                };
                self.value = Value::Text(option);
            }
            Value::Int(_) => match text.trim().parse::<i32>() {
                Ok(number) if self.valid(f64::from(number)) => self.value = Value::Int(number),
                _ => return false,
            },
            Value::Text(_) => self.value = Value::Text(text.to_owned()),
        }
        true
    }
}

fn text_of(value: &Value) -> String {
    match value {
        Value::Boolean(bit) => bit.to_string(),
        Value::Int(number) => number.to_string(),
        Value::Text(text) => text.clone(),
    }
}

/// `DuskConfigEntry.splitList`.
fn split_list(text: &str) -> Vec<String> {
    text.split(',')
        .filter(|part| !part.trim().is_empty())
        .map(|part| part.trim().to_owned())
        .collect()
}

/// `NumberFormat.getIntegerInstance(Locale.US).format((long) number)`.
fn grouped(number: f64) -> String {
    #[allow(clippy::cast_possible_truncation)]
    let value = number as i64;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if value < 0 { format!("-{out}") } else { out }
}

/// Gson's `getAsInt` on a parsed number: `Integer.parseInt`, else `(int) Long.parseLong`, else
/// `new BigDecimal(text).intValue()`, which truncates.
fn int_value(literal: &str) -> Option<i32> {
    if let Ok(number) = literal.parse::<i32>() {
        return Some(number);
    }
    if let Ok(number) = literal.parse::<i64>() {
        #[allow(clippy::cast_possible_truncation)]
        return Some(number as i32);
    }
    // shortcut: a fraction or exponent past `i64` reads as `f64` here, where `BigDecimal` keeps
    // every digit; only a config written by hand has one.
    let number: f64 = literal.parse().ok()?;
    #[allow(clippy::cast_possible_truncation)]
    (number.is_finite() && number.abs() < 9.2e18).then(|| (number.trunc() as i64) as i32)
}

/// A mod's `DuskConfigMod`.
struct ConfigMod {
    name: String,
    modid: String,
    entries: Vec<Entry>,
    /// The module class whose statics hold the values, and whose setters the compiler added.
    class: Option<String>,
    /// A mod `ShouldLoadCheck` turned off: only its enable entry, false.
    disabled: bool,
}

impl ConfigMod {
    fn path(&self) -> PathBuf {
        serilum().join(format!("{}.json", self.modid))
    }

    fn enable(&self) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.enable)
    }

    fn entry_mut(&mut self, name: &str) -> Option<&mut Entry> {
        self.entries
            .iter_mut()
            .find(|entry| entry.spec.name == name)
    }
}

/// Collective's texts, read from its JAR: `getFileHeader` and `createEnableEntry`'s
/// description, with `\u{1}` for the name, and its English language file.
struct Texts {
    header: String,
    enable_description: String,
    lang: HashMap<String, String>,
}

static TEXTS: OnceLock<Texts> = OnceLock::new();
/// Collective's JAR, which holds the JSON files mods request.
static JAR: OnceLock<PathBuf> = OnceLock::new();

fn texts() -> Option<&'static Texts> {
    TEXTS.get()
}

#[derive(Default)]
struct State {
    mods: BTreeMap<String, ConfigMod>,
    known: BTreeSet<String>,
    /// `DuskConfigToggleCache`, once read.
    cache: Option<BTreeMap<String, BTreeMap<String, bool>>>,
    /// The `ServerEntityEvents.ENTITY_LOAD` callbacks.
    entity_load: Vec<Target>,
    /// `GlobalVariables`' name lists, once read: module lists of the permanent arena.
    names: BTreeMap<&'static str, i64>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    state.as_mut().map(f)
}

fn game_config() -> PathBuf {
    PathBuf::from("config")
}

fn serilum() -> PathBuf {
    game_config().join("serilum")
}

/// Names the members of Collective a module calls that the host does not serve: as any slot
/// the host lacks, a call to one fails when it runs, which a mod's paths for its commands or
/// for other mods' slots may never do.
pub(super) fn check(
    module: &pumpkin_hybrid_compat::aot::general_runtime::GeneralModule,
    jar: &Path,
) -> pumpkin_hybrid_compat::Result<()> {
    let unserved: BTreeSet<String> = module
        .host_slots()
        .iter()
        .filter(|slot| slot.class.starts_with("com/natamus/") && !dusk_config::served(&slot.class, &slot.name))
        .map(|slot| format!("{}.{}", slot.class, slot.name))
        .collect();
    if !unserved.is_empty() {
        warn(&format!(
            "{}: de Collective sin servir en el host, que fallarán si se llaman: {}",
            jar.display(),
            unserved.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

/// Whether the pinned Collective is installed.
pub(super) fn installed() -> bool {
    with(|_| ()).is_some()
}

/// Collective's own initializer, before the other mods': its config, then the hook of the
/// joining player.
pub(super) fn install_from_mods() -> pumpkin_hybrid_compat::Result<()> {
    let folder = std::env::current_dir()?.join("mods");
    let Ok(entries) = fs::read_dir(&folder) else {
        return Ok(());
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "jar") {
            continue;
        }
        let hash = pumpkin_hybrid_compat::checksum::digest(fs::File::open(&path)?)?;
        if pumpkin_hybrid_compat::worldgen::host_runtime(&hash) == Some("collective") {
            return install(&path).map_err(|error| format!("{}: {error}", path.display()).into());
        }
    }
    Ok(())
}

fn install(jar: &Path) -> pumpkin_hybrid_compat::Result<()> {
    let mut lang = HashMap::new();
    let text = dusk_config::read_resource(jar, "assets/collective/lang/en_us.json")?;
    if let Json::Object(fields) = Json::parse(&text).ok_or("en_us.json ilegible")? {
        for (key, value) in fields {
            if let Json::Text(value) = value
                && !key.starts_with("_comment_")
            {
                lang.insert(key, value);
            }
        }
    }
    TEXTS
        .set(Texts {
            header: dusk_config::concat_recipe(jar, FILE, "getFileHeader")?,
            enable_description: dusk_config::concat_recipe(jar, MOD, "createEnableEntry")?,
            lang,
        })
        .map_err(|_| "Collective ya está instalado")?;
    super::texts::load_languages(&[jar.to_owned()]);
    let _ = JAR.set(jar.to_owned());
    *STATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(State::default());
    tracing::info!("Loading Collective version 8.87.");
    let specs = dusk_config::read_from_jar(jar, CONFIG)?;
    init("Collective", "collective", specs, None);
    pumpkin_core::world::PLAYER_LOADED_HOOK
        .set(Box::new(player_loaded))
        .map_err(|_| "ya hay un gancho del jugador que entra")?;
    Ok(())
}

/// `DuskConfigMod.isAlwaysEnabled`.
fn always_enabled(modid: &str) -> bool {
    modid == "collective"
        || modid == "hideexperimentalwarning"
        || (modid.starts_with("serilum") && modid.contains("bundle"))
}

/// `DuskConfig.init`: the mod's entries, read from its file or written to it.
fn init(name: &str, modid: &str, specs: Vec<Spec>, class: Option<String>) -> Option<()> {
    let enable_description = texts()?.enable_description.replace('\u{1}', name);
    let mut entries: Vec<Entry> = specs
        .into_iter()
        .map(|spec| Entry {
            value: spec.default.clone(),
            spec,
            enable: false,
        })
        .collect();
    let switch: String = format!(
        "enable{}",
        name.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
    );
    if !always_enabled(modid)
        && !entries
            .iter()
            .any(|entry| entry.spec.name.eq_ignore_ascii_case(&switch))
    {
        entries.insert(0, enable_entry(name, enable_description, true));
    }
    let mut config = ConfigMod {
        name: name.to_owned(),
        modid: modid.to_owned(),
        entries,
        class,
        disabled: false,
    };
    load(&mut config);
    apply(&config);
    with(|state| state.mods.insert(modid.to_owned(), config))?;
    Some(())
}

fn enable_entry(name: &str, description: String, value: bool) -> Entry {
    Entry {
        spec: Spec {
            name: format!("Enable {name}"),
            default: Value::Boolean(true),
            min: MIN_NORMAL,
            max: f64::MAX,
            options: Vec::new(),
            registry: String::new(),
            filter: String::new(),
            description: vec![description],
        },
        value: Value::Boolean(value),
        enable: true,
    }
}

/// Gives the module's statics the values the config holds, outside the state's lock: a setter
/// runs module code.
fn apply(config: &ConfigMod) {
    let (Some(class), Some(module)) = (&config.class, MODULE.get()) else {
        return;
    };
    // A static keeps the string for good: it is made in the permanent arena, as the mod's
    // `<clinit>` made the default.
    let applied = module.in_permanent_arena(|| {
        for entry in config.entries.iter().filter(|entry| !entry.enable) {
            let word = match &entry.value {
                Value::Boolean(bit) => i64::from(*bit),
                Value::Int(number) => i64::from(*number),
                Value::Text(text) => string(text),
            };
            let setter = (
                class.clone(),
                dusk_config::setter(&entry.spec.name),
                format!("({})V", entry.spec.default.descriptor()),
            );
            if invoke(module, &setter, &[word]).is_none() {
                warn(&format!(
                    "Collective: {}.{} sin aplicar",
                    class, entry.spec.name
                ));
            }
        }
    });
    if let Err(error) = applied {
        warn(&format!("Collective: {class}: {error}"));
    }
}

/// `DuskConfigFile.load`.
fn load(config: &mut ConfigMod) {
    let path = config.path();
    let Ok(content) = fs::read_to_string(&path) else {
        for entry in &mut config.entries {
            entry.value = entry.spec.default.clone();
        }
        write(config);
        return;
    };
    let Some(Json::Object(fields)) = Json::parse(&without_trailing_commas(&content)) else {
        for entry in &mut config.entries {
            entry.value = entry.spec.default.clone();
        }
        let unreadable = path.with_file_name(format!("{}.json.unreadable", config.modid));
        if fs::rename(&path, &unreadable).is_ok() {
            tracing::warn!(
                "[{}] Unable to read {}.json. It was kept as {}.json.unreadable and a default config was written.",
                config.name,
                config.modid,
                config.modid
            );
            write(config);
        }
        return;
    };
    let header = texts()
        .map(|texts| texts.header.replace('\u{1}', &config.name))
        .unwrap_or_default();
    let mut rewrite = false;
    let mut count = fields.len();
    match fields.iter().find(|(key, _)| key == "//") {
        Some((_, value)) => {
            count -= 1;
            if value.value_string() != header {
                rewrite = true;
            }
        }
        None => rewrite = true,
    }
    let mut found = 0;
    for entry in &mut config.entries {
        match fields.iter().find(|(key, _)| *key == entry.spec.name) {
            None => {
                entry.value = entry.spec.default.clone();
                rewrite = true;
            }
            Some((_, value)) => {
                found += 1;
                let nested = value.is_nested();
                if !entry.read(value.entry_value()) {
                    entry.value = entry.spec.default.clone();
                    rewrite = true;
                } else if !nested {
                    rewrite = true;
                }
            }
        }
    }
    if rewrite || found != count {
        write(config);
    }
}

/// `ConfigFunctions.readConfigJson`'s `,(\s*[}\]])` → `$1`.
fn without_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (index, &c) in chars.iter().enumerate() {
        if c == ',' {
            let next = chars[index + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}' | ']')) {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// `DuskConfigFile.write`.
fn write(config: &ConfigMod) {
    // A mod `ShouldLoadCheck` turned off keeps its file: only its enable value changes.
    if config.disabled {
        if let Some(entry) = config.enable() {
            patch(&config.path(), &entry.spec.name, json_of(&entry.value));
        }
        return;
    }
    let header = texts()
        .map(|texts| texts.header.replace('\u{1}', &config.name))
        .unwrap_or_default();
    let mut fields = vec![("//".to_owned(), Json::Text(header))];
    for entry in &config.entries {
        let mut nested = Vec::new();
        let comment = entry.comment();
        if !comment.is_empty() {
            nested.push(("//".to_owned(), Json::Text(comment)));
        }
        nested.push(("value".to_owned(), json_of(&entry.value)));
        fields.push((entry.spec.name.clone(), Json::Object(nested)));
    }
    save(&config.path(), &Json::Object(fields));
}

fn json_of(value: &Value) -> Json {
    match value {
        Value::Boolean(bit) => Json::Bool(*bit),
        Value::Int(number) => Json::Number(number.to_string()),
        Value::Text(text) => Json::Text(text.clone()),
    }
}

fn save(path: &Path, json: &Json) {
    let mut text = String::new();
    json.write(&mut text, 0);
    if let Some(parent) = path.parent()
        && fs::create_dir_all(parent).is_err()
    {
        return;
    }
    if let Err(error) = fs::write(path, text) {
        tracing::warn!("Collective: unable to save {} ({error}).", path.display());
    }
}

/// `DuskConfigToggleCache`'s file.
fn cache_path() -> PathBuf {
    PathBuf::from("data/serilum/cache/config/mod_toggles.json")
}

fn last_synced(modid: &str) -> BTreeMap<String, bool> {
    with(|state| {
        let cache = state.cache.get_or_insert_with(|| {
            let mut cache = BTreeMap::new();
            if let Some(Json::Object(mods)) = fs::read_to_string(cache_path())
                .ok()
                .and_then(|text| Json::parse(&without_trailing_commas(&text)))
            {
                for (modid, switches) in mods {
                    let Json::Object(switches) = switches else {
                        continue;
                    };
                    let values = switches
                        .into_iter()
                        .filter_map(|(name, value)| match value {
                            Json::Bool(bit) => Some((name, bit)),
                            _ => None,
                        })
                        .collect();
                    cache.entry(modid).or_insert(values);
                }
            }
            cache
        });
        cache.get(modid).cloned().unwrap_or_default()
    })
    .unwrap_or_default()
}

fn set_last_synced(modid: &str, switches: &[String], enabled: bool) {
    let written = with(|state| {
        let cache = state.cache.get_or_insert_with(BTreeMap::new);
        let synced: BTreeMap<String, bool> = switches
            .iter()
            .map(|name| (name.clone(), enabled))
            .collect();
        if cache.get(modid) == Some(&synced) {
            return None;
        }
        cache.insert(modid.to_owned(), synced);
        Some(Json::Object(
            cache
                .iter()
                .map(|(modid, switches)| {
                    (
                        modid.clone(),
                        Json::Object(
                            switches
                                .iter()
                                .map(|(name, bit)| (name.clone(), Json::Bool(*bit)))
                                .collect(),
                        ),
                    )
                })
                .collect(),
        ))
    })
    .flatten();
    if let Some(json) = written {
        save(&cache_path(), &json);
    }
}

/// `ConfigFunctions.isInIdList` for a mod id: entries may use `*`.
fn in_id_list(list: &str, id: &str) -> bool {
    let path = id.rsplit_once(':').map_or(id, |(_, path)| path);
    list.split(',').any(|raw| {
        let entry = raw.trim().to_lowercase();
        if entry.is_empty() {
            return false;
        }
        let compared = if entry.contains(':') { id } else { path };
        wildcard(&entry, compared)
    })
}

/// `Pattern.quote(entry).replace("*", "\\E.*\\Q")` matched against the whole id.
fn wildcard(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

fn disabled_mods() -> String {
    with(|state| {
        state.mods.get("collective").and_then(|config| {
            config
                .entries
                .iter()
                .find(|entry| entry.spec.name == "disabledSerilumMods")
                .map(Entry::text)
        })
    })
    .flatten()
    .unwrap_or_default()
}

/// `ConfigFunctions.getModEnableValue` on the mod's file: its first `Enable …` key.
fn file_enable(modid: &str) -> Option<(String, bool)> {
    let path = ["json5", "json"]
        .iter()
        .map(|extension| serilum().join(format!("{modid}.{extension}")))
        .find(|path| path.is_file())?;
    let text = fs::read_to_string(path).ok()?;
    let Json::Object(fields) = Json::parse(&without_trailing_commas(&text))? else {
        return None;
    };
    let (key, value) = fields.iter().find(|(key, _)| key.starts_with("Enable "))?;
    Some((
        key.clone(),
        !value
            .entry_value()
            .value_string()
            .eq_ignore_ascii_case("false"),
    ))
}

/// `getModSwitches`: Collective's list, and the mod's own `Enable` entry when it has one.
fn mod_switches(modid: &str) -> Vec<(String, bool)> {
    let mut switches = vec![(
        "collective_list".to_owned(),
        !in_id_list(&disabled_mods(), modid),
    )];
    let in_config = with(|state| {
        state
            .mods
            .get(modid)
            .and_then(ConfigMod::enable)
            .map(|entry| entry.value == Value::Boolean(true))
    })
    .flatten()
    .or_else(|| file_enable(modid).map(|(_, enabled)| enabled));
    if let Some(enabled) = in_config {
        switches.push(("mod_config".to_owned(), enabled));
    }
    switches
}

/// `setModSwitches`: every switch to `enabled`, and the cache.
fn set_mod_switches(modid: &str, switches: Vec<(String, bool)>, enabled: bool) {
    for (name, value) in &switches {
        if *value == enabled {
            continue;
        }
        match name.as_str() {
            "collective_list" => set_listed(modid, !enabled),
            _ => set_mod_enable(modid, enabled),
        }
    }
    let names: Vec<String> = switches.into_iter().map(|(name, _)| name).collect();
    set_last_synced(modid, &names, enabled);
}

/// `DuskConfigModToggles.syncModSwitches`: the mod is enabled when its switches agree, the one
/// changed since the last start winning.
fn sync_mod_switches(modid: &str) -> bool {
    if always_enabled(modid) {
        return true;
    }
    let switches = mod_switches(modid);
    let last = last_synced(modid);
    let (mut changed, mut unchanged) = (Vec::new(), Vec::new());
    for (name, value) in &switches {
        if let Some(previous) = last.get(name) {
            if previous == value {
                unchanged.push(*value);
            } else {
                changed.push(*value);
            }
        }
    }
    let enabled = if !changed.is_empty() {
        !changed.contains(&false)
    } else if !unchanged.is_empty() {
        !unchanged.contains(&false)
    } else {
        switches.iter().all(|(_, value)| *value)
    };
    set_mod_switches(modid, switches, enabled);
    enabled
}

/// `DuskConfigModToggles.onConfigChanged`, which `DuskConfig.write` fires: Collective's list
/// decides every switchable mod, and a mod's own `Enable` entry decides that mod.
fn on_config_changed(modid: &str) {
    if modid == "collective" {
        let switchable: BTreeSet<String> = with(|state| {
            state
                .known
                .iter()
                .cloned()
                .chain(
                    state
                        .mods
                        .values()
                        .filter(|config| config.enable().is_some())
                        .map(|config| config.modid.clone()),
                )
                .collect()
        })
        .unwrap_or_default();
        for other in switchable {
            let enabled = !in_id_list(&disabled_mods(), &other);
            set_mod_switches(&other, mod_switches(&other), enabled);
        }
        return;
    }
    let enabled = with(|state| {
        state
            .mods
            .get(modid)
            .and_then(ConfigMod::enable)
            .map(|entry| entry.value == Value::Boolean(true))
    })
    .flatten();
    if let Some(enabled) = enabled {
        set_mod_switches(modid, mod_switches(modid), enabled);
    }
}

/// `setListed`: the mod enters or leaves Collective's `disabledSerilumMods`.
fn set_listed(modid: &str, disabled: bool) {
    let list = disabled_mods();
    if in_id_list(&list, modid) == disabled {
        return;
    }
    let mut ids: Vec<String> = list
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty() && !id.eq_ignore_ascii_case(modid))
        .map(str::to_owned)
        .collect();
    if disabled {
        ids.push(modid.to_lowercase());
    }
    with(|state| {
        let config = state.mods.get_mut("collective")?;
        config.entry_mut("disabledSerilumMods")?.value = Value::Text(ids.join(","));
        // `writeValue` rewrites the one entry of a file `load` already made match the config.
        write(config);
        Some(())
    });
}

/// `setModEnableValue`: the mod's own `Enable …` entry.
fn set_mod_enable(modid: &str, enabled: bool) {
    let in_memory = with(|state| {
        let config = state.mods.get_mut(modid)?;
        let entry = config.entries.iter_mut().find(|entry| entry.enable)?;
        if entry.value != Value::Boolean(enabled) {
            entry.value = Value::Boolean(enabled);
            write(config);
        }
        Some(())
    })
    .flatten();
    if in_memory.is_some() {
        return;
    }
    let Some((key, _)) = file_enable(modid) else {
        return;
    };
    patch(
        &serilum().join(format!("{modid}.json")),
        &key,
        Json::Bool(enabled),
    );
}

/// `patchConfigFile`: the key's `value` in the file as it is.
fn patch(path: &Path, key: &str, json: Json) {
    // A missing file starts empty; one it cannot read stays as it is.
    let mut fields = match fs::read_to_string(path) {
        Err(_) => Vec::new(),
        Ok(text) => match Json::parse(&without_trailing_commas(&text)) {
            Some(Json::Object(fields)) => fields,
            _ => return,
        },
    };
    let mut found = false;
    for (name, value) in &mut fields {
        if name != key {
            continue;
        }
        found = true;
        match value {
            Json::Object(nested) if nested.iter().any(|(name, _)| name == "value") => {
                for (name, inner) in nested.iter_mut() {
                    if name == "value" {
                        *inner = json.clone();
                    }
                }
            }
            other => *other = Json::Object(vec![("value".to_owned(), json.clone())]),
        }
    }
    if !found {
        fields.push((
            key.to_owned(),
            Json::Object(vec![("value".to_owned(), json)]),
        ));
    }
    save(path, &Json::Object(fields));
}

/// `ShouldLoadCheck.shouldLoad`.
fn should_load(modid: &str) -> bool {
    if !always_enabled(modid) {
        with(|state| state.known.insert(modid.to_owned()));
    }
    if sync_mod_switches(modid) {
        return true;
    }
    // `addDisabledMod`: only its enable entry, false, named from the file's key.
    if let Some((key, _)) = file_enable(modid) {
        let name = key["Enable ".len()..].to_owned();
        let description = texts()
            .map(|texts| texts.enable_description.replace('\u{1}', &name))
            .unwrap_or_default();
        let config = ConfigMod {
            entries: vec![enable_entry(&name, description, false)],
            name,
            modid: modid.to_owned(),
            class: None,
            disabled: true,
        };
        with(|state| state.mods.insert(modid.to_owned(), config));
    }
    false
}

/// `GenerateJSONFiles.getJsonFile`: Collective's copy of one of its JSON files.
fn json_file(file: &str) -> PathBuf {
    serilum().join("collective").join(file)
}

/// `GenerateJSONFiles.requestJSONFile`'s `createFromBundledFileIfMissing`: the file from
/// Collective's `data/collective/json`, written with its Gson's pretty printing.
fn request_json_file(modid: &str, file: &str) {
    let path = json_file(file);
    if path.is_file() {
        return;
    }
    let Some(jar) = JAR.get() else { return };
    let Some(json) = dusk_config::read_resource(jar, &format!("data/collective/json/{file}"))
        .ok()
        .and_then(|text| Json::parse(&text))
    else {
        tracing::warn!("Unable to get Input Stream for: {file}");
        return;
    };
    let mut text = String::new();
    json.write_in(&mut text, 0, "  ");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(&path, text).is_err() {
        tracing::warn!("Unable to write the JSON file: {file}");
        return;
    }
    tracing::info!("JSON file '{file}' generation requested by mod '{modid}'.");
}

/// `JsonFunctions.getStringListFromJsonFile` of Collective's copy of `file`: the strings of its
/// array `key`, none when either is missing.
fn json_list(file: &str, key: &str) -> Vec<String> {
    let Some(Json::Object(fields)) = fs::read_to_string(json_file(file))
        .ok()
        .and_then(|text| Json::parse(&text))
    else {
        return Vec::new();
    };
    match fields.into_iter().find(|(name, _)| name == key) {
        Some((_, Json::Array(items))) => items
            .into_iter()
            .filter_map(|item| match item {
                Json::Text(text) => Some(text),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A `GlobalVariables` name list, the same list each time: read from Collective's JSON file
/// once the server has started it, as `LoadJSONFiles.loadGlobalLists` fills it.
fn names(
    module: &pumpkin_hybrid_compat::aot::general_runtime::GeneralModule,
    key: &'static str,
) -> Option<i64> {
    if let Some(list) = with(|state| state.names.get(key).copied()).flatten() {
        return Some(list);
    }
    let list = module
        .in_permanent_arena(|| {
            let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for name in json_list("entity_names.json", key) {
                pumpkin_hybrid_compat::aot::general_runtime::list_push(list, string(&name))?;
            }
            Some(list)
        })
        .ok()
        .flatten()?;
    pumpkin_hybrid_compat::aot::general_runtime::retain();
    with(|state| state.names.insert(key, list))?;
    Some(list)
}

/// `Component.translatable(key, values)` as the server's language resolves it: Collective's
/// English text with the values, or the key when Collective is not installed.
pub(super) fn translate(key: &str, values: &[String]) -> String {
    if texts().is_none() {
        return key.to_owned();
    }
    let values: Vec<&str> = values.iter().map(String::as_str).collect();
    resolve(key, &values)
}

/// `GearFunctions.getGearStringSplit`: Java's `split("',[\\r\\n]+")`, which drops the
/// trailing empty pieces.
fn gear_lines(gear: &str) -> Vec<String> {
    if gear.is_empty() {
        return vec![String::new()];
    }
    let bytes = gear.as_bytes();
    let (mut lines, mut start, mut at) = (Vec::new(), 0, 0);
    while at + 1 < bytes.len() {
        if bytes[at] == b'\'' && bytes[at + 1] == b',' {
            let mut end = at + 2;
            while end < bytes.len() && matches!(bytes[end], b'\r' | b'\n') {
                end += 1;
            }
            if end > at + 2 {
                lines.push(gear[start..at].to_owned());
                (start, at) = (end, end);
                continue;
            }
        }
        at += 1;
    }
    lines.push(gear[start..].to_owned());
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// `GearFunctions.getStringArrayFromLine`: the line trimmed, without its last comma and with
/// its closing quote, split at its first `" : "`.
fn gear_pair(line: &str) -> Vec<String> {
    let mut line = line.trim().to_owned();
    if line.ends_with(',') {
        line.pop();
    }
    if !line.ends_with('\'') {
        line.push('\'');
    }
    line.splitn(2, " : ").map(ToOwned::to_owned).collect()
}

/// `getSlotStringFromLine`.
fn gear_slot(line: &str) -> String {
    gear_pair(line)[0].replace('\'', "").trim().to_owned()
}

/// `getDataFromStringArray`: the value without its quotes and carriage returns.
fn gear_data(pair: &[String]) -> String {
    let Some(data) = pair.get(1) else {
        return String::new();
    };
    let data = data.strip_prefix('\'').unwrap_or(data);
    let data = data.strip_suffix('\'').unwrap_or(data);
    data.replace('\r', "")
}

/// `TagParser.parseCompoundFully` of the item's text, as `parseFormattedTag` restores it.
fn parse_formatted_tag(data: &str) -> Option<pumpkin_nbt::compound::NbtCompound> {
    let text = data.replace("|n", "\n").replace('‵', "'");
    let mut reader = pumpkin_command::string_reader::StringReader::new(text.as_str());
    let tag = pumpkin_command::snbt::SnbtParser::parse_for_commands(&mut reader).ok()?;
    reader.skip_whitespace();
    if reader.can_read_char() {
        return None;
    }
    match tag {
        pumpkin_nbt::tag::NbtTag::Compound(compound) => Some(compound),
        _ => None,
    }
}

/// `getItemStackFromGearStringLine`: `None` for a line that is no slot's or an item that
/// does not parse, `ItemStack.CODEC`'s stack otherwise (empty when it rejects the tag).
fn gear_item(line: &str) -> Option<pumpkin_data::item_stack::ItemStack> {
    let pair = gear_pair(line);
    if pair.len() != 2 {
        return None;
    }
    let data = gear_data(&pair);
    let decode = |compound: pumpkin_nbt::compound::NbtCompound| {
        pumpkin_data::item_stack::ItemStack::read_item_stack(&compound)
            .filter(|stack| !stack.is_empty())
            .unwrap_or_else(|| pumpkin_data::item_stack::ItemStack::EMPTY.clone())
    };
    let stack = parse_formatted_tag(&data)
        .map(decode)
        .unwrap_or_else(|| pumpkin_data::item_stack::ItemStack::EMPTY.clone());
    if !stack.is_empty() {
        return Some(stack);
    }
    // `extendedFormatDataString`: double quotes as single ones, but between list items.
    let extended = data
        .replace("\",\"", "|||,|||")
        .replace(" \"", " '")
        .replace('"', "'")
        .replace("|||,|||", "\",\"");
    parse_formatted_tag(&extended).map(decode)
}

/// The inventory index of Collective's `Constants.equipmentSlots` by `getName`.
fn equipment_index(player: &Player, slot: &str) -> Option<usize> {
    use pumpkin_data::data_component_impl::EquipmentSlot;
    let slot = match slot.to_ascii_lowercase().as_str() {
        "head" => EquipmentSlot::HEAD,
        "chest" => EquipmentSlot::CHEST,
        "legs" => EquipmentSlot::LEGS,
        "feet" => EquipmentSlot::FEET,
        "offhand" => EquipmentSlot::OFF_HAND,
        _ => return None,
    };
    player.inventory().equipment_slot_index(&slot)
}

/// `Inventory.clearContent`: the main slots, the armour and the off hand.
fn clear_inventory(player: &Player) {
    let inventory = player.inventory();
    for slot in 0..=pumpkin_inventory::player::player_inventory::PlayerInventory::OFF_HAND_SLOT {
        inventory.set_slot(slot, pumpkin_data::item_stack::ItemStack::EMPTY.clone());
    }
}

/// `GearFunctions.setPlayerGearFromGearString(player, gear, effects)`: the inventory is cleared
/// once the first item is found, then each slot gets its item.
// shortcut: an `'effects'` line with effects is skipped (warned); upgrade when a kit uses one.
fn set_player_gear(player: &Player, gear: &str, effects: bool) {
    if effects {
        player.remove_all_effects();
    }
    let mut cleared = false;
    for line in gear_lines(gear) {
        let slot = gear_slot(&line);
        if slot.eq_ignore_ascii_case("effects") && effects {
            if !gear_data(&gear_pair(&line)).is_empty() {
                warn("Collective: los efectos de un equipo no se aplican");
            }
            continue;
        }
        let Some(stack) = gear_item(&line) else { continue };
        if stack.is_empty() {
            continue;
        }
        if !cleared {
            clear_inventory(player);
            cleared = true;
        }
        if is_numeric(&slot) {
            if let Ok(index) = slot.parse::<usize>() {
                player.inventory().set_slot(index, stack);
            }
        } else if let Some(index) = equipment_index(player, &slot) {
            player.inventory().set_slot(index, stack);
        }
    }
}

/// `NumberFunctions.isNumeric`: `-?\\d+(\\.\\d+)?`.
fn is_numeric(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    let text = text.strip_prefix('-').unwrap_or(text);
    match text.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(text),
    }
}

/// A value a scheduled task captured: the server's objects are kept as they are, and the
/// module's stay with the run that made them.
enum Kept {
    Player(Arc<Player>),
    World(Arc<pumpkin_core::world::World>),
    Server(Arc<pumpkin_core::server::Server>),
    Entity(Arc<dyn EntityBase>),
    Word(i64),
}

/// `TaskFunctions.enqueueCollectiveServerTask`'s runnables, with the tick they wait for.
struct Task {
    due: u64,
    target: Target,
    captured: Vec<Kept>,
}

static TASKS: Mutex<Vec<Task>> = Mutex::new(Vec::new());
/// The server ticks so far, as `MinecraftServer.getTickCount`.
static TICKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Collective's server tick: the tasks whose tick has come run, in the order they came.
pub(super) fn server_ticked(module: &pumpkin_hybrid_compat::aot::general_runtime::GeneralModule) {
    let now = TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let due: Vec<Task> = {
        let mut tasks = TASKS.lock().unwrap_or_else(PoisonError::into_inner);
        if tasks.is_empty() {
            return;
        }
        let (due, waiting) = std::mem::take(&mut *tasks).into_iter().partition(|task| task.due <= now);
        *tasks = waiting;
        due
    };
    for task in due {
        let _ = super::reclaimable(module, || {
            super::together(|| {
                let words: Vec<i64> = task
                    .captured
                    .iter()
                    .map(|kept| match kept {
                        Kept::Player(player) => add(Object::Player(player.clone())),
                        Kept::World(world) => add(Object::World(world.clone())),
                        Kept::Server(server) => add(Object::Server(server.clone())),
                        Kept::Entity(entity) => add(Object::Entity(entity.clone())),
                        Kept::Word(word) => *word,
                    })
                    .collect();
                let (class, name, descriptor) = &task.target;
                if !matches!(module.call(class, name, descriptor, &words), Ok((0, _))) {
                    warn(&format!("Collective: la tarea {class}.{name} falló"));
                }
            })
        });
    }
}

/// `StringFunctions.capitalizeEveryWord`: lower case, then each letter that starts a run of
/// letters and digits upper case.
fn capitalize_every_word(text: &str) -> String {
    let mut found = false;
    text.to_lowercase()
        .chars()
        .map(|c| {
            if !found && c.is_alphabetic() {
                found = true;
                c.to_uppercase().next().unwrap_or(c)
            } else {
                if !c.is_numeric() && !c.is_alphabetic() {
                    found = false;
                }
                c
            }
        })
        .collect()
}

/// What the profile lets a mod call of Collective: what the host serves.
pub(super) fn serve(
    module: &pumpkin_hybrid_compat::aot::general_runtime::GeneralModule,
    (class, name, descriptor): (&str, &str, &str),
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    if !installed() {
        return None;
    }
    let answer = match (class, name) {
        ("ShouldLoadCheck", "shouldLoad") => {
            read_string(arguments[0]).map(|modid| i64::from(should_load(&modid)))
        }
        // The update check goes to the network.
        ("RegisterMod", "register") => Some(0),
        ("DuskConfig", "init") if descriptor == dusk_config::INIT_BY_NAME => (|| {
            let name = read_string(arguments[0])?;
            let modid = read_string(arguments[1])?;
            let class = read_string(arguments[2])?;
            let (jar, _) = CODE.get()?;
            let specs = match dusk_config::read_from_jar(jar, &class) {
                Ok(specs) => specs,
                Err(error) => {
                    warn(&format!("Collective: {class}: {error}"));
                    return None;
                }
            };
            init(&name, &modid, specs, Some(class))?;
            Some(0)
        })(),
        ("ServerEntityEvents", "static.ENTITY_LOAD") => {
            Some(constant(Object::EntityLoadEvent, |known| {
                matches!(known, Object::EntityLoadEvent)
            }))
        }
        ("Event", "register") if matches!(this, Some(Object::EntityLoadEvent)) => (|| {
            let target = module.lambda_target(arguments[0])?;
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            with(|state| state.entity_load.push(target))?;
            Some(0)
        })(),
        ("PlayerFunctions", "isJoiningWorldForTheFirstTime")
            if descriptor == "(Lnet/minecraft/world/entity/player/Player;Ljava/lang/String;)Z" =>
        {
            match (argument(arguments[0]), read_string(arguments[1])) {
                (Some(Object::Player(player)), Some(modid)) => {
                    Some(i64::from(first_join(&player, &modid)))
                }
                _ => None,
            }
        }
        // To a command's source, which here is never a client's: the resolved English text.
        // shortcut: a player whose client has Collective's translations gets the English text
        // too; upgrade when the host knows the client's packs.
        ("MessageFunctions", "sendTranslatableMessage")
            if descriptor.starts_with("(Lnet/minecraft/commands/CommandSourceStack;") =>
        {
            const TAIL: &str = "Lnet/minecraft/ChatFormatting;[Ljava/lang/Object;)V";
            let parameters = &descriptor["(Lnet/minecraft/commands/CommandSourceStack;".len()..];
            let (prefix, key, empty_line, tint, values) = match parameters {
                rest if rest == format!("Ljava/lang/String;{TAIL}") => {
                    (None, arguments[1], false, arguments[2], arguments[3])
                }
                rest if rest == format!("Ljava/lang/String;Z{TAIL}") => {
                    (None, arguments[1], arguments[2] != 0, arguments[3], arguments[4])
                }
                rest if rest == format!("Ljava/lang/String;Ljava/lang/String;{TAIL}") => {
                    (Some(arguments[1]), arguments[2], false, arguments[3], arguments[4])
                }
                _ => return Some(None),
            };
            let source = super::source(argument(arguments[0]))?;
            let values: Vec<String> = pumpkin_hybrid_compat::aot::general_runtime::read_array(values)
                .unwrap_or_default()
                .into_iter()
                .map(super::texts::shown)
                .collect();
            let mut text = prefix.and_then(read_string).unwrap_or_default();
            let values: Vec<&str> = values.iter().map(String::as_str).collect();
            text.push_str(&resolve(&read_string(key)?, &values));
            if empty_line {
                source.send_feedback(TextComponent::text(String::new()), false);
            }
            source.send_feedback(message(&text, colour(tint)?), false);
            Some(0)
        }
        // What Starter Kit calls.
        ("GearFunctions", "setPlayerGearFromGearString") => {
            let Object::Player(player) = argument(arguments[0])? else { return Some(None) };
            let gear = read_string(arguments[1])?;
            let effects = descriptor.ends_with("Z)V") && arguments[2] != 0;
            set_player_gear(&player, &gear, effects);
            Some(0)
        }
        // `Inventory.add`, else `drop`: Pumpkin's offer drops what does not fit.
        ("ItemFunctions", "giveOrDropItemStack") => {
            let (Object::Player(player), Object::Stack(stack)) =
                (argument(arguments[0])?, argument(arguments[1])?)
            else {
                return Some(None);
            };
            let given = stack.borrow().clone();
            player.inventory().offer_or_drop_stack(given, player.as_ref());
            Some(0)
        }
        ("NumberFunctions", "isNumeric") => {
            Some(i64::from(read_string(arguments[0]).is_some_and(|text| is_numeric(&text))))
        }
        // The runnable keeps what it captured: the server's objects here, the module's in the
        // run that made them, which stays.
        ("TaskFunctions", "enqueueCollectiveServerTask") => {
            let (target, words) = module.lambda_call(arguments[1])?;
            let captured = words
                .into_iter()
                .map(|word| {
                    if pumpkin_hybrid_compat::aot::general_runtime::handle_of(word).is_none() {
                        return Some(Kept::Word(word));
                    }
                    Some(match argument(word)? {
                        Object::Player(player) => Kept::Player(player),
                        Object::World(world) => Kept::World(world),
                        Object::Server(server) => Kept::Server(server),
                        Object::Entity(entity) => Kept::Entity(entity),
                        _ => return None,
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            #[allow(clippy::cast_sign_loss)]
            let delay = (arguments[2] as i32).max(0) as u64;
            let due = TICKS.load(std::sync::atomic::Ordering::Relaxed) + delay;
            TASKS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Task { due, target, captured });
            Some(0)
        }
        // `server.getWorldPath(LevelResource.ROOT)` without its trailing `/.`, as vanilla's
        // relative `./<level>`, and its last name.
        ("WorldFunctions", "getWorldPath" | "getWorldFolderName") => {
            let server = match argument(arguments[0])? {
                Object::Server(server) => server,
                Object::World(world) => world.server.upgrade()?,
                _ => return Some(None),
            };
            let world = server.worlds.load().first()?.clone();
            let root = world.level.level_folder.root_folder.clone();
            let folder = root.file_name()?.to_string_lossy().into_owned();
            Some(string(&if name == "getWorldFolderName" {
                folder
            } else if root.is_relative() {
                format!("./{}", root.display())
            } else {
                root.display().to_string()
            }))
        }
        // Collective's packets: a client without the mod has no channel for them, so the
        // server registers nothing it would send and sends nothing.
        // shortcut: no client here runs Collective; upgrade when one that does may join.
        // Both give the registrar back, which the mod chains: an inert one.
        ("Network" | "PacketRegistrar", "registerPacket") => {
            Some(constant(Object::Inert, |known| matches!(known, Object::Inert)))
        }
        ("Dispatcher", "sendToClient") => Some(0),
        ("GenerateJSONFiles", "requestJSONFile")
            if descriptor == "(Ljava/lang/String;Ljava/lang/String;)V" =>
        {
            let (modid, file) = (read_string(arguments[0])?, read_string(arguments[1])?);
            request_json_file(&modid, &file);
            Some(0)
        }
        ("GlobalVariables", "static.femaleNames") => names(module, "female_names"),
        ("GlobalVariables", "static.maleNames") => names(module, "male_names"),
        // The config screen's custom files: the client's.
        ("DuskConfigCustomFile", "addText") => Some(0),
        ("ConfigFunctions", "isInIdList")
            if descriptor == "(Ljava/lang/String;Ljava/lang/String;)Z" =>
        {
            let (list, id) = (read_string(arguments[0])?, read_string(arguments[1])?);
            Some(i64::from(in_id_list(&list, &id)))
        }
        // The game directory is the server's, which it runs in.
        ("DataFunctions", "getConfigDirectory") => {
            let directory = std::env::current_dir().ok()?.join(serilum());
            Some(string(&directory.to_string_lossy()))
        }
        // `instanceof AbstractVillager || instanceof Merchant`; the modded ids are no
        // vanilla entity's.
        ("EntityFunctions", "isModdedVillager")
            if descriptor == "(Lnet/minecraft/world/entity/Entity;)Z" =>
        {
            Some(match argument(arguments[0])? {
                Object::Entity(entity) => i64::from(matches!(
                    entity.get_entity().entity_type.resource_name,
                    "villager" | "wandering_trader"
                )),
                _ => 0,
            })
        }
        ("EntityFunctions", "nameEntity") => {
            let name = read_string(arguments[1])?;
            if !name.is_empty() {
                match argument(arguments[0])? {
                    Object::Entity(entity) => entity
                        .get_entity()
                        .set_custom_name(pumpkin_util::text::TextComponent::text(name)),
                    Object::Player(player) => player
                        .get_entity()
                        .set_custom_name(pumpkin_util::text::TextComponent::text(name)),
                    _ => return Some(None),
                }
            }
            Some(0)
        }
        ("StringFunctions", "capitalizeEveryWord") => {
            Some(string(&capitalize_every_word(&read_string(arguments[0])?)))
        }
        // shortcut: the separator is a literal, as Serilum's mods pass; upgrade to a regex when
        // one passes a pattern.
        ("StringFunctions", "sequenceCount") => {
            let (text, separator) = (read_string(arguments[0])?, read_string(arguments[1])?);
            if separator.is_empty() {
                return Some(None);
            }
            Some(i64::try_from(text.matches(separator.as_str()).count()).ok()?)
        }
        ("ColourFunctions", "getById") => {
            // An `int` argument is its raw word.
            #[allow(clippy::cast_possible_truncation)]
            let id = arguments[0] as i32;
            Some(match u8::try_from(id) {
                Ok(id) if id < 16 => formatting(id),
                // `RESET` below zero and `null` from 16, which First Join Message's ranges
                // never reach.
                _ => return Some(None),
            })
        }
        ("MessageFunctions", "sendMessage")
            if descriptor
                == "(Lnet/minecraft/world/entity/player/Player;Ljava/lang/String;Lnet/minecraft/ChatFormatting;)V" =>
        {
            match (
                argument(arguments[0]),
                read_string(arguments[1]),
                colour(arguments[2]),
            ) {
                (Some(Object::Player(player)), Some(text), Some(colour)) => {
                    if !text.is_empty() {
                        player.send_system_message(&message(&text, colour));
                    }
                    Some(0)
                }
                _ => None,
            }
        }
        // `sendMessage(source, component, emptyLineBefore)`: `sendSuccess` of an empty line first.
        ("MessageFunctions", "sendMessage")
            if descriptor
                == "(Lnet/minecraft/commands/CommandSourceStack;Lnet/minecraft/network/chat/MutableComponent;Z)V" =>
        {
            let source = super::source(argument(arguments[0]))?;
            let text = super::texts::read(arguments[1])?;
            if arguments[2] != 0 {
                source.send_feedback(TextComponent::text(String::new()), false);
            }
            source.send_feedback(text, false);
            Some(0)
        }
        ("MessageFunctions", "sendMessage")
            if descriptor
                == "(Lnet/minecraft/commands/CommandSourceStack;Ljava/lang/String;Lnet/minecraft/ChatFormatting;)V" =>
        {
            let source = super::source(argument(arguments[0]))?;
            let (text, tint) = (read_string(arguments[1])?, colour(arguments[2])?);
            source.send_feedback(message(&text, tint), false);
            Some(0)
        }
        ("MessageFunctions", "broadcastMessage")
            if descriptor
                == "(Lnet/minecraft/world/level/Level;Ljava/lang/String;Lnet/minecraft/ChatFormatting;)V" =>
        {
            match (
                argument(arguments[0]),
                read_string(arguments[1]),
                colour(arguments[2]),
            ) {
                (Some(Object::World(world)), Some(text), Some(colour)) => {
                    if !text.is_empty() {
                        let text = message(&text, colour);
                        if let Some(server) = world.server.upgrade() {
                            for player in server.get_all_players() {
                                player.send_system_message(&text);
                            }
                        }
                    }
                    Some(0)
                }
                _ => None,
            }
        }
        ("Player" | "ServerPlayer" | "Entity", "instanceof")
            if matches!(this, Some(Object::Player(_))) =>
        {
            Some(1)
        }
        ("Player" | "ServerPlayer" | "Entity", "getName") => match this {
            Some(Object::Player(player)) => {
                Some(add(super::texts::literal(player.gameprofile.name.clone())))
            }
            _ => return None,
        },
        _ => return None,
    };
    Some(answer)
}

/// `ChatFormatting`'s colour of name `name`, in its order: the colours are its first sixteen,
/// then the formats.
pub(super) fn colour_named(name: &str) -> Option<i64> {
    const COLOURS: [&str; 22] = [
        "BLACK", "DARK_BLUE", "DARK_GREEN", "DARK_AQUA", "DARK_RED", "DARK_PURPLE", "GOLD",
        "GRAY", "DARK_GRAY", "BLUE", "GREEN", "AQUA", "RED", "LIGHT_PURPLE", "YELLOW", "WHITE",
        "OBFUSCATED", "BOLD", "STRIKETHROUGH", "UNDERLINE", "ITALIC", "RESET",
    ];
    let id = COLOURS.iter().position(|colour| *colour == name)?;
    Some(formatting(u8::try_from(id).ok()?))
}

fn formatting(id: u8) -> i64 {
    constant(
        Object::Formatting(id),
        |known| matches!(known, Object::Formatting(other) if *other == id),
    )
}

fn colour(word: i64) -> Option<NamedColor> {
    match argument(word)? {
        Object::Formatting(id) => named(id),
        _ => None,
    }
}

pub(super) fn named(id: u8) -> Option<NamedColor> {
    use NamedColor::{
        Aqua, Black, Blue, DarkAqua, DarkBlue, DarkGray, DarkGreen, DarkPurple, DarkRed, Gold,
        Gray, Green, LightPurple, Red, White, Yellow,
    };
    [
        Black,
        DarkBlue,
        DarkGreen,
        DarkAqua,
        DarkRed,
        DarkPurple,
        Gold,
        Gray,
        DarkGray,
        Blue,
        Green,
        Aqua,
        Red,
        LightPurple,
        Yellow,
        White,
    ]
    .get(usize::from(id))
    .copied()
}

/// `MessageFunctions.buildMessage` without a link: a literal in the colour.
// shortcut: Collective makes `http` and `www.` in a message clickable links; the host sends them
// as text, which is what a player sees but cannot click.
fn message(text: &str, colour: NamedColor) -> TextComponent {
    TextComponent::text(text.to_owned()).color_named(colour)
}

/// `PlayerFunctions.isJoiningWorldForTheFirstTime(player, modid)`: the tag marks the first
/// join; it counts only near the spawn the player would get.
fn first_join(player: &Arc<Player>, modid: &str) -> bool {
    let tag = format!("collective.firstJoin.{modid}");
    let entity = player.get_entity();
    {
        let mut tags = entity
            .scoreboard_tags
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if tags.contains(&tag) {
            return false;
        }
        tags.insert(tag);
    }
    let world = player.world();
    let info = world.level_info.load();
    let (mut dimension, mut spawn) = (
        pumpkin_data::dimension::Dimension::OVERWORLD,
        (info.spawn_x, info.spawn_y, info.spawn_z),
    );
    let radius = info.game_rules.respawn_radius;
    drop(info);
    if let Some(point) = player
        .respawn_point
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        dimension = point.dimension.clone();
        spawn = (point.position.0.x, point.position.0.y, point.position.0.z);
    }
    if dimension != world.dimension {
        return false;
    }
    let position = entity.block_pos.load();
    // `BlockPos.closerThan`: the squared distance below the radius, at the spawn's height.
    let (dx, dz) = (
        i64::from(position.0.x - spawn.0),
        i64::from(position.0.z - spawn.2),
    );
    let check = (radius * 2).max(1);
    dx * dx + dz * dz < check * check
}

/// The engine's call once a joining player is in its level: Fabric API's `ENTITY_LOAD`.
fn player_loaded(player: &Arc<Player>) {
    let Some(module) = MODULE.get() else {
        return;
    };
    let callbacks = with(|state| state.entity_load.clone()).unwrap_or_default();
    for callback in &callbacks {
        let words = [
            add(Object::Player(player.clone())),
            add(Object::World(player.world())),
        ];
        invoke(module, callback, &words);
    }
}

/// The `/collective` command, as Collective registers it.
pub(super) fn command_nodes() -> Vec<CommandDetachedNode> {
    if !installed() {
        return Vec::new();
    }
    let help = || Help;
    let mut config = literal("config")
        .requires(Requirement(Arc::new(admin)))
        .executes(ShowMods);
    let modids: Vec<String> =
        with(|state| state.mods.keys().cloned().collect()).unwrap_or_default();
    for modid in modids {
        let keys: Vec<String> = with(|state| {
            state.mods[&modid]
                .entries
                .iter()
                .map(|entry| entry.spec.name.replace(' ', ""))
                .collect()
        })
        .unwrap_or_default();
        let mut get = literal("get");
        let mut set = literal("set");
        let mut reset = literal("reset");
        for key in keys {
            get = get.then(literal(key.clone()).executes(Get(modid.clone(), key.clone())));
            set = set.then(
                literal(key.clone()).then(
                    argument_node("value", StringArgumentType::GreedyPhrase)
                        .executes(Set(modid.clone(), key.clone())),
                ),
            );
            reset = reset.then(literal(key.clone()).executes(Reset(modid.clone(), key)));
        }
        config = config.then(
            literal(modid.clone())
                .executes(ShowValues(modid.clone()))
                .then(get)
                .then(set)
                .then(reset)
                .then(literal("reload").executes(Reload(modid))),
        );
    }
    vec![
        command("collective", "")
            .executes(help())
            .then(literal("help").executes(help()))
            .then(config)
            .into(),
    ]
}

/// `Permissions.COMMANDS_ADMIN`.
fn admin(source: &CommandSource) -> bool {
    source
        .player_or_none()
        .is_none_or(|player| player.permission_lvl.load() as u8 >= 3)
}

/// `TranslationResolver.resolve`: Collective's English text, with `String.format`'s `%s`.
fn resolve(key: &str, arguments: &[&str]) -> String {
    let Some(value) = texts().and_then(|texts| texts.lang.get(key).cloned()) else {
        return key.to_owned();
    };
    format(&value, arguments)
}

/// A text's pattern (`%s`, `%1$s`, `%%`) with its values.
pub(super) fn format(value: &str, arguments: &[&str]) -> String {
    let mut out = String::new();
    let mut next = 0;
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut position = String::new();
        while let Some(digit) = chars.peek().copied().filter(char::is_ascii_digit) {
            position.push(digit);
            chars.next();
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some('$') if !position.is_empty() => {
                chars.next();
                let index: usize = position.parse().unwrap_or(1);
                out.push_str(arguments.get(index - 1).copied().unwrap_or(""));
            }
            Some('s') => {
                out.push_str(arguments.get(next).copied().unwrap_or(""));
                next += 1;
            }
            // A pattern `String.format` rejects leaves the text as it is.
            _ => return value.to_owned(),
        }
    }
    out
}

fn say(source: &CommandSource, text: String, colour: NamedColor, empty_line: bool) {
    if empty_line {
        source.send_feedback(TextComponent::text(String::new()), false);
    }
    source.send_feedback(TextComponent::text(text).color_named(colour), false);
}

struct Help;

impl CommandExecutor for Help {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let source = &context.source;
        if admin(source) {
            say(
                source,
                resolve("collective.shared.message.adminusage", &["Collective"]),
                NamedColor::Gold,
                true,
            );
            say(
                source,
                " /collective reset headcache".to_owned(),
                NamedColor::DarkGreen,
                false,
            );
            say(
                source,
                format!(
                    "     {}",
                    resolve("collective.collective.message.headcachehelp", &[])
                ),
                NamedColor::Gray,
                false,
            );
            say(
                source,
                " /collective config <modid>".to_owned(),
                NamedColor::DarkGreen,
                false,
            );
            say(
                source,
                format!(
                    "     {}",
                    resolve("collective.collective.message.confighelp", &[])
                ),
                NamedColor::Gray,
                false,
            );
        }
        Ok(1)
    }
}

struct ShowMods;

impl CommandExecutor for ShowMods {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let modids: Vec<String> =
            with(|state| state.mods.keys().cloned().collect()).unwrap_or_default();
        say(
            &context.source,
            resolve(
                "collective.collective.message.configmods",
                &[&modids.join(", ")],
            ),
            NamedColor::DarkGreen,
            true,
        );
        Ok(1)
    }
}

struct ShowValues(String);

impl CommandExecutor for ShowValues {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let lines = with(|state| {
            let config = state.mods.get(&self.0)?;
            Some((
                config.name.clone(),
                config
                    .entries
                    .iter()
                    .map(|entry| format!(" {}: {}", entry.spec.name.replace(' ', ""), entry.text()))
                    .collect::<Vec<_>>(),
            ))
        })
        .flatten();
        if let Some((name, lines)) = lines {
            say(
                &context.source,
                resolve("collective.collective.gui.configtitle", &[&name]),
                NamedColor::Gold,
                true,
            );
            for line in lines {
                say(&context.source, line, NamedColor::DarkGreen, false);
            }
        }
        Ok(1)
    }
}

/// Runs `f` on the mod's config taken out of the state, so `f` may run module code, and puts it
/// back.
fn with_mod(modid: &str, f: impl FnOnce(&mut ConfigMod)) {
    let Some(mut config) = with(|state| state.mods.remove(modid)).flatten() else {
        return;
    };
    f(&mut config);
    with(|state| state.mods.insert(modid.to_owned(), config));
}

/// The entry `key` of the mod, by its command key.
fn edit<R>(modid: &str, key: &str, f: impl FnOnce(&mut ConfigMod, usize) -> R) -> Option<R> {
    with(|state| {
        let config = state.mods.get_mut(modid)?;
        let index = config
            .entries
            .iter()
            .position(|entry| entry.spec.name.replace(' ', "") == key)?;
        Some(f(config, index))
    })
    .flatten()
}

/// `showEntryInfo`: the comment and the default.
fn entry_info(source: &CommandSource, comment: String, default: String) {
    if !comment.is_empty() {
        say(source, format!(" {comment}"), NamedColor::Gray, false);
    }
    say(
        source,
        format!(
            " {}",
            resolve("collective.collective.message.configdefault", &[&default])
        ),
        NamedColor::Gray,
        false,
    );
}

struct Get(String, String);

impl CommandExecutor for Get {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        if let Some((text, comment, default)) = edit(&self.0, &self.1, |config, index| {
            let entry = &config.entries[index];
            (entry.text(), entry.comment(), text_of(&entry.spec.default))
        }) {
            say(
                &context.source,
                resolve("options.generic_value", &[&self.1, &text]),
                NamedColor::DarkGreen,
                true,
            );
            entry_info(&context.source, comment, default);
        }
        Ok(1)
    }
}

/// `saveConfig` and the messages after a change.
fn saved(source: &CommandSource, modid: &str, key: &str, text: &str, enable: bool) {
    with_mod(modid, |config| {
        write(config);
        apply(config);
    });
    on_config_changed(modid);
    say(
        source,
        resolve("collective.collective.message.configset", &[key, text]),
        NamedColor::DarkGreen,
        false,
    );
    if enable {
        say(
            source,
            resolve("collective.collective.message.configrestart", &[]),
            NamedColor::Gold,
            false,
        );
    }
}

struct Set(String, String);

impl CommandExecutor for Set {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let value = StringArgumentType::get(context, "value")?.trim().to_owned();
        let outcome = edit(&self.0, &self.1, |config, index| {
            let entry = &mut config.entries[index];
            let ok = entry.set_from_text(&value);
            (
                ok,
                entry.text(),
                entry.comment(),
                text_of(&entry.spec.default),
                entry.enable,
            )
        });
        let Some((ok, text, comment, default, enable)) = outcome else {
            return Ok(0);
        };
        if !ok {
            say(
                &context.source,
                resolve("collective.collective.message.configinvalid", &[&value]),
                NamedColor::Red,
                false,
            );
            entry_info(&context.source, comment, default);
            return Ok(0);
        }
        saved(&context.source, &self.0, &self.1, &text, enable);
        Ok(1)
    }
}

struct Reset(String, String);

impl CommandExecutor for Reset {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let Some((text, enable)) = edit(&self.0, &self.1, |config, index| {
            let entry = &mut config.entries[index];
            entry.value = entry.spec.default.clone();
            (entry.text(), entry.enable)
        }) else {
            return Ok(0);
        };
        saved(&context.source, &self.0, &self.1, &text, enable);
        Ok(1)
    }
}

struct Reload(String);

impl CommandExecutor for Reload {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let path = serilum().join(format!("{}.json", self.0));
        if path.is_file()
            && fs::read_to_string(&path)
                .ok()
                .and_then(|text| Json::parse(&without_trailing_commas(&text)))
                .is_none()
        {
            say(
                &context.source,
                resolve("collective.collective.message.configunreadable", &[]),
                NamedColor::Red,
                false,
            );
            return Ok(0);
        }
        with_mod(&self.0, |config| {
            load(config);
            apply(config);
        });
        on_config_changed(&self.0);
        say(
            &context.source,
            resolve("collective.collective.message.configreloaded", &[]),
            NamedColor::DarkGreen,
            false,
        );
        Ok(1)
    }
}

/// JSON as Gson's `JsonObject` keeps it: fields in their order, numbers as written.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn parse(text: &str) -> Option<Self> {
        let mut parser = Parser {
            chars: text.chars().collect(),
            at: 0,
        };
        let value = parser.value()?;
        parser.space();
        (parser.at == parser.chars.len()).then_some(value)
    }

    /// `ConfigFunctions.isNestedEntry`.
    fn is_nested(&self) -> bool {
        matches!(self, Self::Object(fields) if fields.iter().any(|(key, _)| key == "value"))
    }

    /// `ConfigFunctions.getEntryValue`.
    fn entry_value(&self) -> &Self {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(key, _)| key == "value")
                .map_or(self, |(_, value)| value),
            other => other,
        }
    }

    /// `ConfigFunctions.getValueString`.
    fn value_string(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Bool(bit) => bit.to_string(),
            Self::Number(text) | Self::Text(text) => text.clone(),
            other => {
                let mut out = String::new();
                other.compact(&mut out);
                out
            }
        }
    }

    fn compact(&self, out: &mut String) {
        match self {
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.compact(out);
                }
                out.push(']');
            }
            Self::Object(fields) => {
                out.push('{');
                for (index, (key, value)) in fields.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    quote(key, out);
                    out.push(':');
                    value.compact(out);
                }
                out.push('}');
            }
            other => other.write(out, 0),
        }
    }

    /// Gson's `JsonWriter` with a tab indent and no HTML escaping.
    fn write(&self, out: &mut String, depth: usize) {
        self.write_in(out, depth, "\t");
    }

    /// Gson's `JsonWriter` indenting by `unit` (`setPrettyPrinting` is two spaces), with no
    /// HTML escaping.
    fn write_in(&self, out: &mut String, depth: usize, unit: &str) {
        let indent = |out: &mut String, depth: usize| {
            out.push('\n');
            out.extend(std::iter::repeat_n(unit, depth));
        };
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(bit) => out.push_str(if *bit { "true" } else { "false" }),
            Self::Number(text) => out.push_str(text),
            Self::Text(text) => quote(text, out),
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    indent(out, depth + 1);
                    item.write_in(out, depth + 1, unit);
                }
                if !items.is_empty() {
                    indent(out, depth);
                }
                out.push(']');
            }
            Self::Object(fields) => {
                out.push('{');
                for (index, (key, value)) in fields.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    indent(out, depth + 1);
                    quote(key, out);
                    out.push_str(": ");
                    value.write_in(out, depth + 1, unit);
                }
                if !fields.is_empty() {
                    indent(out, depth);
                }
                out.push('}');
            }
        }
    }
}

/// `JsonWriter.string` without HTML escaping.
fn quote(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

// shortcut: strict JSON after the trailing commas go; Gson's lenient parser also takes comments
// and unquoted keys, which only a config edited by hand has.
struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn space(&mut self) {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: char) -> Option<()> {
        self.space();
        (self.chars.get(self.at) == Some(&c)).then(|| self.at += 1)
    }

    fn value(&mut self) -> Option<Json> {
        self.space();
        match *self.chars.get(self.at)? {
            '{' => {
                self.at += 1;
                let mut fields: Vec<(String, Json)> = Vec::new();
                if self.eat('}').is_some() {
                    return Some(Json::Object(fields));
                }
                loop {
                    self.space();
                    let key = self.text()?;
                    self.eat(':')?;
                    let value = self.value()?;
                    // A repeated key keeps its first place and its last value, as Gson's map.
                    match fields.iter_mut().find(|(name, _)| *name == key) {
                        Some(field) => field.1 = value,
                        None => fields.push((key, value)),
                    }
                    if self.eat(',').is_none() {
                        self.eat('}')?;
                        return Some(Json::Object(fields));
                    }
                }
            }
            '[' => {
                self.at += 1;
                let mut items = Vec::new();
                if self.eat(']').is_some() {
                    return Some(Json::Array(items));
                }
                loop {
                    items.push(self.value()?);
                    if self.eat(',').is_none() {
                        self.eat(']')?;
                        return Some(Json::Array(items));
                    }
                }
            }
            '"' => self.text().map(Json::Text),
            _ => {
                let start = self.at;
                while self
                    .chars
                    .get(self.at)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '.'))
                {
                    self.at += 1;
                }
                let word: String = self.chars[start..self.at].iter().collect();
                match word.as_str() {
                    "true" => Some(Json::Bool(true)),
                    "false" => Some(Json::Bool(false)),
                    "null" => Some(Json::Null),
                    number if number.parse::<f64>().is_ok() => {
                        Some(Json::Number(number.to_owned()))
                    }
                    _ => None,
                }
            }
        }
    }

    fn text(&mut self) -> Option<String> {
        if self.chars.get(self.at) != Some(&'"') {
            return None;
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let c = *self.chars.get(self.at)?;
            self.at += 1;
            match c {
                '"' => return Some(out),
                '\\' => {
                    let escaped = *self.chars.get(self.at)?;
                    self.at += 1;
                    out.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'u' => {
                            let hex: String =
                                self.chars.get(self.at..self.at + 4)?.iter().collect();
                            self.at += 4;
                            char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?
                        }
                        other => other,
                    });
                }
                c => out.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_as_gson_with_a_tab_indent() {
        let json = Json::Object(vec![
            ("//".to_owned(), Json::Text("a \"b\" <c>".to_owned())),
            (
                "x".to_owned(),
                Json::Object(vec![("value".to_owned(), Json::Number("2".to_owned()))]),
            ),
        ]);
        let mut out = String::new();
        json.write(&mut out, 0);
        assert_eq!(
            out,
            "{\n\t\"//\": \"a \\\"b\\\" <c>\",\n\t\"x\": {\n\t\t\"value\": 2\n\t}\n}"
        );
        assert_eq!(
            Json::parse(&without_trailing_commas(&format!("{out},"))),
            None
        );
        assert_eq!(
            Json::parse(&without_trailing_commas("{\"a\": [1, 2,],}")).map(|_| ()),
            Some(())
        );
    }

    #[test]
    fn numbers_and_lists_read_as_collective_does() {
        assert_eq!(grouped(3_600_000.0), "3,600,000");
        assert_eq!(grouped(15.0), "15");
        assert_eq!(int_value("2.5"), Some(2));
        assert!(in_id_list("other, firstJoin*", "firstjoinmessage"));
        assert!(!in_id_list("first", "firstjoinmessage"));
        assert!(wildcard("a*c*e", "abcde"));
    }
}
