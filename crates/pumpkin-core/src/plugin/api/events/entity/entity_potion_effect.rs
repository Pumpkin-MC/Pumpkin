use pumpkin_macros::{Event, cancellable};

/// What happens to the effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectAction {
    /// The entity did not have the effect yet.
    Added,
    /// An existing effect is upgraded, refreshed or replaced by a queued weaker one.
    Changed,
    /// A single effect is taken away.
    Removed,
    /// Every effect is taken away at once, e.g. milk, death or totem.
    Cleared,
}

/// Why the effect changes, grouped by where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectCause {
    Potion(EffectPotionCause),
    Item(EffectItemCause),
    Block(EffectBlockCause),
    Mob(EffectMobCause),
    Command,
    /// Effects removed on death.
    Death,
    /// An enchantment effect.
    Enchantment,
    /// The effect ran out.
    Expiration,
    /// Bad omen turning into a raid or trial omen.
    Omen,
    Plugin,
    /// Hero of the village after a won raid.
    Raid,
    Unknown,
}

/// A potion reaching the entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectPotionCause {
    Drink,
    Splash,
    /// Standing in a lingering potion cloud.
    AreaEffectCloud,
    /// Hit by a tipped or spectral arrow.
    Arrow,
}

/// An item being used up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectItemCause {
    /// Eating or drinking something that is not a potion.
    Food,
    Milk,
    /// A totem of undying.
    Totem,
}

/// A block or block entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectBlockCause {
    Beacon,
    /// A bell revealing raiders.
    Bell,
    Conduit,
    /// Touching a block, e.g. a wither rose, eyeblossom or noxious gas.
    Contact,
}

/// Another mob, or the entity's own mob behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectMobCause {
    /// An attack, sting or bullet.
    Attack,
    /// An area effect, e.g. elder guardian fatigue or warden darkness.
    Area,
    /// An axolotl playing dead or rewarding its helper.
    Axolotl,
    /// A mob converting or being cured.
    Conversion,
    /// A dolphin's grace.
    Dolphin,
    /// An illusioner's spell.
    Illusion,
    /// A nautilus' breath.
    Nautilus,
    /// Effects a spider spawns with.
    SpiderSpawn,
    /// A villager levelling up after a trade.
    VillagerTrade,
}

/// Fired before a status effect is added, changed or removed.
///
/// Cancelling keeps the current state. For `Added` and `Changed`, `duration` and `amplifier`
/// may be changed; for `Removed` and `Cleared` they show the effect being removed.
/// Cancelling a `Removed` `Expiration` keeps the effect; it fires again only once the effect
/// changed.
/// When a queued weaker effect is to take over, a `Changed` `Expiration` comes first:
/// cancelling it drops the queued effect, and a cancelled `Removed` `Expiration` after it
/// keeps the active effect without bringing the queue back.
#[cancellable]
#[derive(Event, Clone)]
pub struct EntityPotionEffectEvent {
    /// The ID of the entity.
    pub entity_id: i32,
    /// Effect name.
    pub effect_name: String,
    /// Duration in ticks, `-1` for infinite.
    pub duration: i32,
    /// Amplifier.
    pub amplifier: u8,
    pub action: EffectAction,
    pub cause: EffectCause,
    /// Duration of the effect the entity has now, if any.
    pub old_duration: Option<i32>,
    /// Amplifier of the effect the entity has now, if any.
    pub old_amplifier: Option<u8>,
}

impl EntityPotionEffectEvent {
    #[must_use]
    #[expect(clippy::too_many_arguments, reason = "one field each")]
    pub const fn new(
        entity_id: i32,
        effect_name: String,
        duration: i32,
        amplifier: u8,
        action: EffectAction,
        cause: EffectCause,
        old_duration: Option<i32>,
        old_amplifier: Option<u8>,
    ) -> Self {
        Self {
            entity_id,
            effect_name,
            duration,
            amplifier,
            action,
            cause,
            old_duration,
            old_amplifier,
            cancelled: false,
        }
    }
}
