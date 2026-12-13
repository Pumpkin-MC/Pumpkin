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

/// Why the effect changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectCause {
    /// Standing in a lingering potion cloud.
    AreaEffectCloud,
    /// Hit by a tipped or spectral arrow.
    Arrow,
    /// A mob's attack, sting or bullet.
    Attack,
    /// An axolotl playing dead or rewarding its helper.
    Axolotl,
    Beacon,
    /// A bell revealing raiders.
    Bell,
    /// Touching a block, e.g. a wither rose, eyeblossom or noxious gas.
    Block,
    Command,
    Conduit,
    /// A mob converting or being cured.
    Conversion,
    Death,
    /// A dolphin's grace.
    Dolphin,
    /// An enchantment effect.
    Enchantment,
    /// The effect ran out.
    Expiration,
    /// Eating or drinking something that is not a potion.
    Food,
    /// An illusioner's spell.
    Illusion,
    /// Drinking milk.
    Milk,
    /// A mob's area effect, e.g. elder guardian fatigue or warden darkness.
    MobArea,
    /// A nautilus' breath.
    Nautilus,
    /// Bad omen turning into a raid or trial omen.
    Omen,
    Plugin,
    PotionDrink,
    PotionSplash,
    /// Hero of the village after a won raid.
    Raid,
    /// Effects a spider spawns with.
    SpiderSpawn,
    /// A totem of undying.
    Totem,
    /// A villager levelling up after a trade.
    VillagerTrade,
    Unknown,
}

/// Fired before a status effect is added, changed or removed.
///
/// Cancelling keeps the current state. For `Added` and `Changed`, `duration` and `amplifier`
/// may be changed; for `Removed` and `Cleared` they show the effect being removed.
/// Cancelling an `Expiration` keeps the effect, and the event fires again next tick.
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
