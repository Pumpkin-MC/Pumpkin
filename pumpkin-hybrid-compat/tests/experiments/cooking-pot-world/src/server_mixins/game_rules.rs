//! The game rules a mod adds (Fabric's `GameRuleRegistry`): their defaults, `/gamerule` for
//! them and their values, which last with the world in `mod_game_rules.json`. And the engine's
//! rules by the names they had before 1.21.11, in an instance of such a version.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use pumpkin_core::command::{
    argument_builder::{ArgumentBuilder, argument as argument_node, command, literal},
    argument_types::core::{bool::BoolArgumentType, integer::IntegerArgumentType},
    context::command_context::CommandContext,
    node::{CommandExecutor, CommandExecutorResult, detached::CommandDetachedNode},
};
use pumpkin_hybrid_compat::aot::general_runtime::read_string;
use pumpkin_data::game_rules::{GameRule, GameRuleRegistry, GameRuleValue};
use pumpkin_util::{text::TextComponent, version::JavaMinecraftVersion};
use serde_json::{Map, Value};

use super::{Object, argument, level::RULES, level::named, warn};

/// A mod's rule and a value's type, as fields of `GameRules` that vanilla does not have.
const RULE: &str = "mod:";
const KIND: &str = "type:";

#[derive(Default)]
struct Rules {
    /// Each rule's default, in the order they were registered.
    defaults: Vec<(String, Value)>,
    /// What the world's file and the command set, also for a mod that is not here now.
    set: Map<String, Value>,
    file: Option<PathBuf>,
}

static STATE: LazyLock<Mutex<Rules>> = LazyLock::new(Mutex::default);

fn with<R>(run: impl FnOnce(&mut Rules) -> R) -> R {
    run(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

impl Rules {
    /// A rule's value: what was set when it is of the rule's type, else its default.
    fn get(&self, name: &str) -> Option<Value> {
        let (_, default) = self.defaults.iter().find(|(rule, _)| rule == name)?;
        let set = self.set.get(name).filter(|set| set.is_boolean() == default.is_boolean());
        Some(set.unwrap_or(default).clone())
    }

    fn put(&mut self, name: &str, value: Value) -> std::io::Result<()> {
        self.set.insert(name.to_owned(), value);
        let Some(file) = &self.file else { return Ok(()) };
        // Whole or not at all: a stop halfway keeps the older file.
        let new = file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(&self.set)?)?;
        std::fs::rename(new, file)
    }
}

/// The value a rule's type starts with: `type:true`, `type:20`.
fn kind(word: i64) -> Option<Value> {
    let Object::ServerConstant(class, field) = argument(word)? else { return None };
    (class == RULES).then_some(())?;
    serde_json::from_str(field.strip_prefix(KIND)?).ok()
}

pub(super) fn serve(class: &str, name: &str, descriptor: &str, arguments: &[i64]) -> Option<Option<i64>> {
    let kind_of = |value: String| Some(named(RULES, &format!("{KIND}{value}")));
    Some(match (class, name) {
        ("GameRules$BooleanValue", "create") | ("GameRuleFactory", "createBooleanRule") => {
            kind_of((arguments[0] != 0).to_string())
        }
        // shortcut: a range or a change listener of the rule is not kept.
        ("GameRules$IntegerValue", "create") | ("GameRuleFactory", "createIntRule") if descriptor.starts_with("(I") => {
            kind_of((arguments[0] as i32).to_string())
        }
        ("GameRuleRegistry", "register") => {
            let (rule, default) = (read_string(*arguments.first()?)?, kind(*arguments.get(2)?)?);
            with(|rules| rules.defaults.push((rule.clone(), default)));
            Some(named(RULES, &format!("{RULE}{rule}")))
        }
        _ => return None,
    })
}

/// What `getBoolean` and `getInt` give for a mod's rule by its key.
pub(super) fn value(word: i64) -> Option<i64> {
    let Object::ServerConstant(class, field) = argument(word)? else { return None };
    (class == RULES).then_some(())?;
    match with(|rules| rules.get(field.strip_prefix(RULE)?))? {
        Value::Bool(value) => Some(value.into()),
        value => value.as_i64(),
    }
}

/// The rules' names before 1.21.11 and the engine's; `!` when they say the opposite.
// shortcut: `spawnChunkRadius` is left out, as the engine keeps no spawn chunks.
const OLDER: [(&str, &str); 50] = [
    ("announceAdvancements", "show_advancement_messages"),
    ("blockExplosionDropDecay", "block_explosion_drop_decay"),
    ("commandBlockOutput", "command_block_output"),
    ("commandModificationBlockLimit", "max_block_modifications"),
    ("disableElytraMovementCheck", "!elytra_movement_check"),
    ("disableRaids", "!raids"),
    ("doDaylightCycle", "advance_time"),
    ("doEntityDrops", "entity_drops"),
    ("doFireTick", "fire_spread_radius_around_player"),
    ("doImmediateRespawn", "immediate_respawn"),
    ("doInsomnia", "spawn_phantoms"),
    ("doLimitedCrafting", "limited_crafting"),
    ("doMobLoot", "mob_drops"),
    ("doMobSpawning", "spawn_mobs"),
    ("doPatrolSpawning", "spawn_patrols"),
    ("doTileDrops", "block_drops"),
    ("doTraderSpawning", "spawn_wandering_traders"),
    ("doVinesSpread", "spread_vines"),
    ("doWardenSpawning", "spawn_wardens"),
    ("doWeatherCycle", "advance_weather"),
    ("drowningDamage", "drowning_damage"),
    ("enderPearlsVanishOnDeath", "ender_pearls_vanish_on_death"),
    ("fallDamage", "fall_damage"),
    ("fireDamage", "fire_damage"),
    ("forgiveDeadPlayers", "forgive_dead_players"),
    ("freezeDamage", "freeze_damage"),
    ("globalSoundEvents", "global_sound_events"),
    ("keepInventory", "keep_inventory"),
    ("lavaSourceConversion", "lava_source_conversion"),
    ("logAdminCommands", "log_admin_commands"),
    ("maxCommandChainLength", "max_command_sequence_length"),
    ("maxCommandForkCount", "max_command_forks"),
    ("maxEntityCramming", "max_entity_cramming"),
    ("mobExplosionDropDecay", "mob_explosion_drop_decay"),
    ("mobGriefing", "mob_griefing"),
    ("naturalRegeneration", "natural_health_regeneration"),
    ("playersNetherPortalCreativeDelay", "players_nether_portal_creative_delay"),
    ("playersNetherPortalDefaultDelay", "players_nether_portal_default_delay"),
    ("playersSleepingPercentage", "players_sleeping_percentage"),
    ("projectilesCanBreakBlocks", "projectiles_can_break_blocks"),
    ("randomTickSpeed", "random_tick_speed"),
    ("reducedDebugInfo", "reduced_debug_info"),
    ("sendCommandFeedback", "send_command_feedback"),
    ("showDeathMessages", "show_death_messages"),
    ("snowAccumulationHeight", "max_snow_accumulation_height"),
    ("spawnRadius", "respawn_radius"),
    ("spectatorsGenerateChunks", "spectators_generate_chunks"),
    ("tntExplosionDropDecay", "tnt_explosion_drop_decay"),
    ("universalAnger", "universal_anger"),
    ("waterSourceConversion", "water_source_conversion"),
];
/// `fire_spread_radius_around_player` as `doFireTick` was: vanilla's own radius, or none.
const FIRE_RADIUS: i64 = 128;

/// An older rule's value and the engine's, each from the other. The value of `doFireTick` is
/// whether the radius is not 0.
fn older(name: &str, value: GameRuleValue<&i64, &bool>) -> Value {
    match value {
        GameRuleValue::Int(radius) if name == "doFireTick" => Value::Bool(*radius != 0),
        GameRuleValue::Int(value) => Value::from(*value),
        GameRuleValue::Bool(value) => Value::Bool(*value != name.starts_with("disable")),
    }
}

fn newer(name: &str, value: &Value) -> GameRuleValue<i64, bool> {
    match value.as_bool() {
        Some(spreads) if name == "doFireTick" => GameRuleValue::Int(if spreads { FIRE_RADIUS } else { 0 }),
        Some(value) => GameRuleValue::Bool(value != name.starts_with("disable")),
        None => GameRuleValue::Int(value.as_i64().unwrap_or(0)),
    }
}

fn engine_rule(name: &str) -> Option<GameRule> {
    GameRule::all().iter().find(|rule| rule.to_string() == name.trim_start_matches('!')).cloned()
}

/// A rule of `/gamerule`: a mod's by its name, or the engine's by an older name.
#[derive(Clone)]
struct Rule(String, Option<GameRule>);

struct Query(Rule);

impl CommandExecutor for Query {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let Rule(name, engine) = &self.0;
        let value = match engine {
            Some(rule) => older(name, context.server().level_info.load().game_rules.get(rule)),
            None => with(|rules| rules.get(name)).unwrap_or(Value::Null),
        };
        tell(context, "commands.gamerule.query", name, &value, false);
        Ok(number(&value))
    }
}

struct Set(Rule, bool);

impl CommandExecutor for Set {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let Rule(name, engine) = &self.0;
        let value = if self.1 {
            Value::Bool(BoolArgumentType::get(context, "value")?)
        } else {
            Value::from(IntegerArgumentType::get(context, "value")?)
        };
        if let Some(rule) = engine {
            let info = &context.server().level_info;
            let mut new = (**info.load()).clone();
            match (new.game_rules.get_mut(rule), newer(name, &value)) {
                (GameRuleValue::Int(old), GameRuleValue::Int(new)) => *old = new,
                (GameRuleValue::Bool(old), GameRuleValue::Bool(new)) => *old = new,
                _ => return Ok(0),
            }
            info.store(Arc::new(new));
        } else if let Err(error) = with(|rules| rules.put(name, value.clone())) {
            warn(&format!("La regla {name} vale hasta que el servidor pare: {error}"));
        }
        tell(context, "commands.gamerule.set", name, &value, true);
        Ok(number(&value))
    }
}

fn number(value: &Value) -> i32 {
    value.as_bool().map_or_else(|| value.as_i64().unwrap_or(0) as i32, i32::from)
}

fn tell(context: &CommandContext, key: &'static str, rule: &str, value: &Value, broadcast: bool) {
    let words = [TextComponent::text(rule.to_owned()), TextComponent::text(value.to_string())];
    context.source.send_feedback(TextComponent::translate_cross(key, key, words), broadcast);
}

/// Reads the world's values and gives the rules' branches of `/gamerule`, which join the
/// engine's own.
pub(super) fn command_node(world: PathBuf) -> Option<CommandDetachedNode> {
    let file = world.join("mod_game_rules.json");
    let set = match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            warn(&format!("{}: {error}; las reglas de los mods valen lo de fábrica", file.display()));
            Map::new()
        }),
        Err(_) => Map::new(),
    };
    let defaults = with(|rules| {
        (rules.set, rules.file) = (set, Some(file));
        rules.defaults.clone()
    });
    let mut rules: Vec<(Rule, Value)> =
        defaults.into_iter().map(|(name, default)| (Rule(name, None), default)).collect();
    // shortcut: the engine's own names stay beside them; vanilla of these versions has not got
    // them. `spectatorsGenerateChunks` counts for a spectator when it next moves.
    if super::texts::version() < JavaMinecraftVersion::V_1_21_11 {
        let factory = GameRuleRegistry::default();
        rules.extend(OLDER.iter().filter_map(|&(name, new)| {
            let rule = engine_rule(new)?;
            let value = older(name, factory.get(&rule));
            Some((Rule(name.to_owned(), Some(rule)), value))
        }));
    }
    if rules.is_empty() {
        return None;
    }
    let mut node = command("gamerule", "Sets or queries a game rule value.");
    for (rule, default) in rules {
        let branch = literal(rule.0.clone()).executes(Query(rule.clone()));
        node = node.then(if default.is_boolean() {
            branch.then(argument_node("value", BoolArgumentType).executes(Set(rule, true)))
        } else {
            let bounds = rule.1.as_ref().and_then(GameRule::int_bounds);
            let kind = bounds.map_or_else(IntegerArgumentType::any, |(min, max)| IntegerArgumentType::new(min, max));
            branch.then(argument_node("value", kind).executes(Set(rule, false)))
        });
    }
    Some(node.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rule has its default until it is set, and a value of another type does not count.
    #[test]
    fn a_rule_keeps_its_default_until_set() {
        let file = std::env::temp_dir().join(format!("mod-rules-{}.json", std::process::id()));
        let mut rules = Rules {
            defaults: vec![("shiny".into(), Value::Bool(false)), ("range".into(), Value::from(20))],
            set: Map::from_iter([("range".to_owned(), Value::Bool(true)), ("gone".to_owned(), Value::from(1))]),
            file: Some(file.clone()),
        };
        assert_eq!(rules.get("shiny"), Some(Value::Bool(false)));
        assert_eq!(rules.get("range"), Some(Value::from(20)));
        assert_eq!(rules.get("gone"), None);
        rules.put("shiny", Value::Bool(true)).unwrap();
        assert_eq!(rules.get("shiny"), Some(Value::Bool(true)));
        let saved: Map<String, Value> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!((saved["shiny"].clone(), saved["gone"].clone()), (Value::Bool(true), Value::from(1)));
    }

    /// Every older name is a rule of the engine's, whose value comes back as it was given.
    #[test]
    fn older_names_are_the_engines_rules() {
        let factory = GameRuleRegistry::default();
        for (name, new) in OLDER {
            let rule = engine_rule(new).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(new.starts_with('!'), name.starts_with("disable"), "{name}");
            let value = older(name, factory.get(&rule));
            let back = match newer(name, &value) {
                GameRuleValue::Int(new) => older(name, GameRuleValue::Int(&new)),
                GameRuleValue::Bool(new) => older(name, GameRuleValue::Bool(&new)),
            };
            assert_eq!(back, value, "{name}");
        }
        let raids = factory.get(&GameRule::Raids);
        assert_eq!(older("disableRaids", raids), Value::Bool(false));
        assert!(matches!(newer("doFireTick", &Value::Bool(false)), GameRuleValue::Int(0)));
        assert_eq!(older("doFireTick", factory.get(&GameRule::FireSpreadRadiusAroundPlayer)), Value::Bool(true));
    }
}
