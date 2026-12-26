use pumpkin_data::attributes::Attributes;
use pumpkin_macros::cancellable;

use crate::entity::attributes::ModifierOperation;
use crate::plugin::Payload;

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
// TODO: derive `Event` to give it to Wasm plugins, once the API compiler maps its types.
#[cancellable]
#[derive(Clone)]
pub struct EntityAttributeChangeEvent {
    /// The ID of the entity.
    pub entity_id: i32,
    pub attribute: &'static Attributes,
    pub action: AttributeAction,
    pub cause: AttributeCause,
    /// The new base value, or the modifier's amount.
    pub value: f64,
    /// The modifier's id, for modifier actions.
    pub modifier_id: Option<String>,
    /// The modifier's operation, for modifier actions.
    pub operation: Option<ModifierOperation>,
    /// The base value before, or the amount of the modifier being replaced or removed.
    pub old_value: Option<f64>,
}

impl Payload for EntityAttributeChangeEvent {
    fn get_name_static() -> &'static str {
        "EntityAttributeChangeEvent"
    }

    fn get_name(&self) -> &'static str {
        Self::get_name_static()
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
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
