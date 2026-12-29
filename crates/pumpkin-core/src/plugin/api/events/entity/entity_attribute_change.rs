use pumpkin_data::attributes::Attributes;
use pumpkin_macros::{Event, cancellable};

use crate::entity::attributes::ModifierOperation;

/// What changes on the attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeAction {
    /// The base value changes.
    SetBase,
    /// A modifier is added, or replaces one with the same id.
    AddModifier,
    /// A modifier is taken away.
    RemoveModifier,
}

/// Why the attribute changes, grouped by where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeCause {
    Item(AttributeItemCause),
    Mob(AttributeMobCause),
    Command,
    /// A status effect starting or ending.
    Effect,
    Plugin,
    /// Starting or stopping to sprint.
    Sprint,
    /// Freezing in powder snow.
    Freeze,
    Unknown,
}

/// An item the entity wears or holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeItemCause {
    /// An item put on or taken off.
    Equipment,
    /// An enchantment, e.g. efficiency on the held tool.
    Enchantment,
}

/// The mob's own stats or behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeMobCause {
    /// Behaviour, e.g. an angry enderman or a drinking witch.
    Behavior,
    /// A foal inheriting its parents' stats.
    Breed,
    /// Random stats or bonuses rolled when a mob spawns.
    Spawn,
}

/// Fired before an attribute's base value or one of its modifiers changes.
///
/// Cancelling keeps the attribute as it is. `value` is the new base value, or the
/// modifier's amount; it may be changed for `SetBase` and `AddModifier`.
///
/// Status effects do not fire it yet when they add or remove their modifiers.
///
/// Neither does loading a saved entity, nor the loss of all modifiers on a respawn after death;
/// items kept with `keepInventory` then ask for theirs again.
///
/// A Wasm plugin is usually not asked about changes its own calls make, as the call waits for
/// the event.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct EntityAttributeChangeEvent {
    /// The ID of the entity.
    pub entity_id: i32,
    pub attribute: &'static Attributes,
    pub action: AttributeAction,
    pub cause: AttributeCause,
    /// The new base value, or the modifier's amount.
    #[event(writable)]
    pub value: f64,
    /// The modifier's id, for modifier actions.
    pub modifier_id: Option<String>,
    /// The modifier's operation, for modifier actions.
    pub operation: Option<ModifierOperation>,
    /// The base value before, or the amount of the modifier being replaced or removed.
    pub old_value: Option<f64>,
}

impl EntityAttributeChangeEvent {
    #[must_use]
    #[expect(clippy::too_many_arguments, reason = "one field each")]
    pub const fn new(
        entity_id: i32,
        attribute: &'static Attributes,
        action: AttributeAction,
        cause: AttributeCause,
        value: f64,
        modifier_id: Option<String>,
        operation: Option<ModifierOperation>,
        old_value: Option<f64>,
    ) -> Self {
        Self {
            entity_id,
            attribute,
            action,
            cause,
            value,
            modifier_id,
            operation,
            old_value,
            cancelled: false,
        }
    }
}
