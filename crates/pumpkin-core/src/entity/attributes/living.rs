//! The attributes of a living entity: changing them, equipment modifiers and syncing.

use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::{AttributeModifiersImpl, EnchantmentsImpl, EquipmentSlot};
use pumpkin_data::item_stack::ItemStack;

use crate::enchantment::EnchantmentHelper;
use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use pumpkin_util::stack_list::StackList;
use std::sync::atomic::{AtomicU64, Ordering};

use pumpkin_protocol::bedrock::client::update_attributes::CUpdateAttributes as BeUpdateAttributes;
use pumpkin_protocol::java::client::play::CUpdateAttributes as JeUpdateAttributes;

use super::{
    ATTRIBUTE_COUNT, ApprovedRemoval, AttributeInstance, Modifier, ModifierId, ModifierOperation,
    ModifierSpec, attribute_modifier_slot_matches, attributes_by_id, bedrock_attribute_update,
    get_attribute_behaviour, java_attribute_update, modifier_value,
    movement_speed::POWDER_SNOW_SLOW,
};
use crate::entity::player::Player;
use crate::net::ClientPlatform;
use crate::plugin::api::events::entity::{
    AttributeAction, AttributeCause, AttributeItemCause, EntityAttributeChangeEvent,
};

/// An equipment modifier a slot asked for: what it requested and what it installed, so an
/// unchanged request is not asked about again.
#[derive(Clone, Debug)]
pub(crate) struct EquipmentModifier {
    attribute: u8,
    id: ModifierId,
    requested: (u64, ModifierOperation),
    /// `None` when a plugin cancelled it.
    installed: Option<(u64, ModifierOperation)>,
    /// The revision of the attribute's modifier when the running update began or asked.
    seen: Option<u64>,
    /// Equipment or enchantment, also when the modifier is taken off again.
    cause: AttributeCause,
}

impl EquipmentModifier {
    fn is(&self, attribute: u8, id: &str) -> bool {
        self.attribute == attribute && self.id == id
    }

    fn wanted_in(&self, desired: &[DesiredModifier]) -> bool {
        desired
            .iter()
            .any(|(attribute, modifier, _)| self.is(attribute.id, &modifier.id))
    }
}

/// A slot's equipment modifiers and the update that set them; a newer update for the slot
/// takes over from one still asking plugins.
#[derive(Debug, Default)]
pub(crate) struct EquipmentSlotModifiers {
    request: u64,
    publication: u64,
    modifiers: Vec<EquipmentModifier>,
}

/// A slot whose equipment modifiers are being swapped, as claimed by `request`.
struct EquipmentUpdate<'a> {
    slot: &'a EquipmentSlot,
    stack: &'a ItemStack,
    request: u64,
    /// The newest request of its batch; what a later one sets came from a listener.
    batch: u64,
    /// The modifiers to settle, when only these are asked about again.
    only: Option<Vec<(u8, ModifierId)>>,
}

impl EquipmentUpdate<'_> {
    fn concerns(&self, attribute: u8, id: &str) -> bool {
        self.only.as_ref().is_none_or(|only| {
            only.iter()
                .any(|(other, only)| *other == attribute && only == id)
        })
    }
}

type DesiredModifier = (&'static Attributes, Modifier, AttributeCause);

/// What plugins answered for a batch of slots, each entry with its slot's index.
#[derive(Default)]
struct EquipmentAnswers {
    /// Still wanted by the same slot, or settled before: neither asked about nor touched.
    kept: Vec<(usize, EquipmentModifier)>,
    /// Now wanted by another slot of the batch, which takes them over.
    moved: Vec<(usize, EquipmentModifier)>,
    removals: Vec<(
        usize,
        EquipmentModifier,
        &'static Attributes,
        Option<ApprovedRemoval>,
    )>,
    additions: Vec<EquipmentAddition>,
}

impl EquipmentAnswers {
    /// The latest approved addition of `id` that is still `current`, with its position.
    fn latest_addition(
        &self,
        attribute: u8,
        id: &str,
        current: impl Fn(&EquipmentAddition) -> bool,
    ) -> Option<(usize, (f64, ModifierOperation))> {
        self.additions
            .iter()
            .enumerate()
            .rev()
            .find_map(|(position, addition)| {
                let approved = addition.approved.as_ref()?;
                (addition.tracked.is(attribute, id) && current(addition))
                    .then_some((position, (approved.amount, approved.operation)))
            })
    }
}

struct EquipmentAddition {
    slot: usize,
    tracked: EquipmentModifier,
    attribute: &'static Attributes,
    /// `None` when a plugin cancelled it.
    approved: Option<Modifier>,
    /// The earlier addition of the batch it replaces, which the answer counts on.
    replaces: Option<usize>,
}

/// Ids equipment updates, so an older one cannot commit over a newer one.
static NEXT_EQUIPMENT_REQUEST: AtomicU64 = AtomicU64::new(0);

/// A toggled modifier plugins are being asked about; a newer toggle of it takes its place.
#[derive(Debug)]
pub(crate) struct PendingToggle {
    attribute: u8,
    id: &'static str,
    request: u64,
}

/// Ids toggles, so one a listener superseded does not commit.
static NEXT_TOGGLE: AtomicU64 = AtomicU64::new(0);

/// Marks a [`LivingEntity`] as reading its saved NBT until dropped.
pub struct NbtLoad<'a>(&'a LivingEntity);

impl Drop for NbtLoad<'_> {
    fn drop(&mut self) {
        self.0.loading_nbt.store(false, Ordering::Relaxed);
    }
}

impl LivingEntity {
    /// Restores saved state without asking plugins: attribute changes made while the
    /// returned guard lives, like a mob's baby or size bonus, fire no
    /// `EntityAttributeChangeEvent`.
    #[must_use]
    pub fn load_nbt(&self) -> NbtLoad<'_> {
        self.loading_nbt.store(true, Ordering::Relaxed);
        NbtLoad(self)
    }

    /// Applies the attribute modifiers of the given stacks to their slots. Returns, per entry,
    /// whether its slot still holds this update: `false` when a newer one (e.g. one a listener
    /// made) took the slot over meanwhile.
    pub fn apply_equipment_attribute_modifiers(
        &self,
        equipment: &[(EquipmentSlot, ItemStack)],
    ) -> Vec<bool> {
        // Every slot is claimed before the first listener runs, so a nested update of a later
        // slot also wins over this batch.
        let mut updates: Vec<EquipmentUpdate<'_>> = {
            let mut map = self
                .equipment_attribute_modifier_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let count = equipment.len() as u64;
            let before = NEXT_EQUIPMENT_REQUEST.fetch_add(count, Ordering::Relaxed);
            equipment
                .iter()
                .zip(before + 1..)
                .map(|((slot, stack), request)| {
                    map.entry(slot.clone()).or_default().request = request;
                    EquipmentUpdate {
                        slot,
                        stack,
                        request,
                        batch: before + count,
                        only: None,
                    }
                })
                .collect()
        };
        // Vanilla goes through the slots in this order, so the last one wins a shared id.
        updates.sort_by_key(|update| update.slot.discriminant());
        self.apply_equipment_updates(&updates);
        updates.sort_by_key(|update| update.request);
        // A listener may have taken over any slot, also one already committed.
        let map = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        updates
            .iter()
            .map(|update| Self::owns_equipment_slot(&map, update.slot, update.request))
            .collect()
    }

    /// Claims the slots for an update that sends their stacks to clients.
    pub(crate) fn claim_equipment_publication(
        &self,
        equipment: &[(EquipmentSlot, ItemStack)],
    ) -> u64 {
        let publication = NEXT_EQUIPMENT_REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
        let mut map = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (slot, _) in equipment {
            map.entry(slot.clone()).or_default().publication = publication;
        }
        publication
    }

    /// Whether no later update has sent the slot's stack since `publication` claimed it.
    pub(crate) fn publishes_equipment(&self, slot: &EquipmentSlot, publication: u64) -> bool {
        self.equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slot)
            .is_none_or(|entry| entry.publication <= publication)
    }

    /// Re-applies the attribute modifiers of every equipped stack.
    pub fn apply_current_equipment_attribute_modifiers(&self) {
        self.apply_equipment_attribute_modifiers(&self.snapshot_equipped_stacks());
    }

    /// Whether `request` still owns the slot; an empty slot no update holds counts as taken.
    fn owns_equipment_slot(
        map: &crate::entity::living::EquipmentModifierIds,
        slot: &EquipmentSlot,
        request: u64,
    ) -> bool {
        map.get(slot).is_some_and(|entry| entry.request == request)
    }

    /// Whether a listener put `id` in another slot while this batch was asked about; it then
    /// belongs to that slot, as if its change came after the batch.
    fn listener_holds_modifier(
        map: &crate::entity::living::EquipmentModifierIds,
        update: &EquipmentUpdate<'_>,
        attribute: u8,
        id: &str,
    ) -> bool {
        map.values().any(|entry| {
            entry.request > update.batch
                && entry
                    .modifiers
                    .iter()
                    .any(|modifier| modifier.installed.is_some() && modifier.is(attribute, id))
        })
    }

    /// Every slot, like vanilla `collectEquipmentChanges`: empty slots still holding modifiers
    /// included, and a player's main hand, which lives in its inventory.
    pub(crate) fn snapshot_equipped_stacks(&self) -> Vec<(EquipmentSlot, ItemStack)> {
        let mut stacks: Vec<(EquipmentSlot, ItemStack)> = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .equipment
            .iter()
            .map(|(slot, stack)| (slot.clone(), stack.clone()))
            .collect();
        if let Some(player) = self
            .entity
            .world
            .load()
            .get_player_by_id(self.entity.entity_id)
        {
            stacks.retain(|(slot, _)| !matches!(slot, EquipmentSlot::MainHand(_)));
            stacks.push((EquipmentSlot::MAIN_HAND, player.inventory.held_item()));
        }
        let tracked: Vec<EquipmentSlot> = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, entry)| {
                entry
                    .modifiers
                    .iter()
                    .any(|modifier| modifier.installed.is_some())
            })
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in tracked {
            if !stacks.iter().any(|(held, _)| *held == slot) {
                stacks.push((slot, ItemStack::EMPTY.clone()));
            }
        }
        stacks
    }

    /// The `(attribute, modifier id)` of every active effect's modifiers.
    fn effect_modifiers(&self) -> Vec<(u8, &'static str)> {
        self.active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .flat_map(|effect_type| effect_type.attribute_modifiers)
            .map(|modifier| (modifier.attribute.id, modifier.id))
            .collect()
    }

    /// Drops every modifier but those of active effects, as a vanilla respawn keeps only
    /// base values.
    pub fn clear_attribute_modifiers(&self) {
        // The powder snow slow is gone too, so it is set again on the next tick.
        self.powder_snow_slow_ticks.store(0, Ordering::Relaxed);
        self.equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let effect_modifiers = self.effect_modifiers();
        let owned_by_effect = |attribute: u8, id: &str| {
            effect_modifiers
                .iter()
                .any(|&(owner, owned)| owner == attribute && owned == id)
        };
        for (&attribute, instance) in self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
        {
            instance.retain_modifiers(|id| owned_by_effect(attribute, id));
        }
    }

    /// Swaps the slots' equipment modifiers for the ones their stacks give, like vanilla
    /// `collectEquipmentChanges`: every slot's old ones go before any slot's new ones come.
    ///
    /// Plugins are asked first, then everything is committed at once, but only for slots no
    /// newer update (e.g. one a listener made) took over meanwhile. Modifiers a slot already
    /// has and still wants (a durability-only change), or that move to another slot of the
    /// batch unchanged, stay as they are, without asking plugins again.
    fn apply_equipment_updates(&self, updates: &[EquipmentUpdate<'_>]) {
        let previous: Vec<Vec<EquipmentModifier>> = {
            let map = self
                .equipment_attribute_modifier_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            updates
                .iter()
                .map(|update| {
                    map.get(update.slot)
                        .map(|entry| entry.modifiers.clone())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|modifier| EquipmentModifier {
                            seen: self.modifier_revision(modifier.attribute, &modifier.id),
                            ..modifier
                        })
                        .collect()
                })
                .collect()
        };
        let answers = self.ask_equipment_updates(updates, &previous);
        let again = self.commit_equipment_updates(updates, &previous, answers);
        if again.is_empty() {
            return;
        }
        // A newer update holds a slot these counted on, or a plugin cancelled a modifier that
        // was to move. They settle on their own, everything else keeps its answer.
        let rest: Vec<EquipmentUpdate<'_>> = updates
            .iter()
            .enumerate()
            .filter_map(|(index, update)| {
                let only: Vec<(u8, ModifierId)> = again
                    .iter()
                    .filter(|(slot, ..)| *slot == index)
                    .map(|(_, attribute, id)| (*attribute, id.clone()))
                    .collect();
                (!only.is_empty()).then_some(EquipmentUpdate {
                    only: Some(only),
                    ..*update
                })
            })
            .collect();
        self.apply_equipment_updates(&rest);
    }

    fn ask_equipment_updates(
        &self,
        updates: &[EquipmentUpdate<'_>],
        previous: &[Vec<EquipmentModifier>],
    ) -> EquipmentAnswers {
        let desired: Vec<Vec<DesiredModifier>> = updates
            .iter()
            .map(|update| Self::equipment_modifiers(update.slot, update.stack))
            .collect();
        let mut answers = EquipmentAnswers::default();
        self.ask_equipment_removals(updates, previous, &desired, &mut answers);
        self.ask_equipment_additions(updates, previous, &desired, &mut answers);
        answers
    }

    fn equipment_update_superseded(&self, update: &EquipmentUpdate<'_>) -> bool {
        let map = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !Self::owns_equipment_slot(&map, update.slot, update.request)
    }

    fn equipment_modifier_taken(
        &self,
        update: &EquipmentUpdate<'_>,
        attribute: u8,
        id: &str,
    ) -> bool {
        let map = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::listener_holds_modifier(&map, update, attribute, id)
    }

    /// Whether a listener set the modifier itself since plugins were asked about it.
    fn set_since(&self, modifier: &EquipmentModifier) -> bool {
        self.modifier_set_since(modifier.attribute, &modifier.id, modifier.seen)
    }

    fn ask_equipment_removals(
        &self,
        updates: &[EquipmentUpdate<'_>],
        previous: &[Vec<EquipmentModifier>],
        desired: &[Vec<DesiredModifier>],
        answers: &mut EquipmentAnswers,
    ) {
        let hand_over = updates.iter().all(|update| update.only.is_none());
        for (index, update) in updates.iter().enumerate() {
            for previous in &previous[index] {
                // Also when a listener just asked about this slot took it over.
                if self.equipment_update_superseded(update) {
                    break;
                }
                if !update.concerns(previous.attribute, &previous.id) {
                    answers.kept.push((index, previous.clone()));
                    continue;
                }
                if previous.installed.is_none()
                    || previous.wanted_in(&desired[index])
                    || self.equipment_modifier_taken(update, previous.attribute, &previous.id)
                    || self.set_since(previous)
                {
                    continue;
                }
                if hand_over && desired.iter().any(|desired| previous.wanted_in(desired)) {
                    answers.moved.push((index, previous.clone()));
                } else if let Some(attribute) = attributes_by_id(previous.attribute) {
                    let approval =
                        self.approve_modifier_removal(attribute, &previous.id, previous.cause);
                    answers
                        .removals
                        .push((index, previous.clone(), attribute, approval));
                }
            }
        }
    }

    fn ask_equipment_additions(
        &self,
        updates: &[EquipmentUpdate<'_>],
        previous: &[Vec<EquipmentModifier>],
        desired: &[Vec<DesiredModifier>],
        answers: &mut EquipmentAnswers,
    ) {
        let hand_over = updates.iter().all(|update| update.only.is_none());
        for (index, update) in updates.iter().enumerate() {
            for (attribute, modifier, cause) in desired[index].iter().cloned() {
                if self.equipment_update_superseded(update) {
                    break;
                }
                if !update.concerns(attribute.id, &modifier.id) {
                    continue;
                }
                let requested = modifier_value(modifier.amount, modifier.operation);
                // What this one replaces: an earlier slot's of this batch, else the current one.
                let seen = self.modifier_revision(attribute.id, &modifier.id);
                let batched = answers.latest_addition(attribute.id, &modifier.id, |addition| {
                    !self.equipment_update_superseded(&updates[addition.slot])
                        && !self.set_since(&addition.tracked)
                });
                let old = batched
                    .map(|(_, earlier)| earlier)
                    .or_else(|| self.get_attribute_modifier(attribute, &modifier.id));
                let in_place = |installed: Option<(u64, ModifierOperation)>| {
                    installed.is_some()
                        && installed
                            == old.map(|(amount, operation)| modifier_value(amount, operation))
                };
                // The same request as last time (a durability-only change) keeps its outcome:
                // an amount a plugin rewrote stays, a veto is not asked again. One replaced
                // since, e.g. by another slot, is put back like in vanilla.
                if let Some(same) = previous[index].iter().find(|previous| {
                    previous.is(attribute.id, &modifier.id) && previous.requested == requested
                }) && (same.installed.is_none()
                    || (batched.is_none() && in_place(same.installed)))
                {
                    answers.kept.push((index, same.clone()));
                    continue;
                }
                // Vanilla `AttributeMap.getInstance` is null for attributes the type lacks:
                // nothing to track, so the request is made again once the attribute exists.
                if !self.has_attribute(attribute) {
                    continue;
                }
                let mut tracked = EquipmentModifier {
                    attribute: attribute.id,
                    id: modifier.id.clone(),
                    requested,
                    installed: None,
                    seen,
                    cause,
                };
                // Already replaced by a listener's later change, so there is nothing to ask.
                if self.equipment_modifier_taken(update, attribute.id, &tracked.id) {
                    tracked.installed = Some(requested);
                    answers.kept.push((index, tracked));
                    continue;
                }
                // Moved here from another slot, the same request keeps its outcome as well.
                let moved = previous
                    .iter()
                    .zip(desired)
                    .filter(|_| hand_over && batched.is_none())
                    .flat_map(|(previous, desired)| {
                        previous
                            .iter()
                            .filter(|previous| !previous.wanted_in(desired))
                    })
                    .find(|previous| {
                        previous.is(attribute.id, &modifier.id) && previous.requested == requested
                    });
                let approved = match (moved, old) {
                    (Some(moved), _) if moved.installed.is_none() => None,
                    (Some(moved), Some((amount, operation))) if in_place(moved.installed) => {
                        Some(Modifier {
                            amount,
                            operation,
                            ..modifier
                        })
                    }
                    _ => self.approve_modifier_over(attribute, modifier, cause, old),
                };
                answers.additions.push(EquipmentAddition {
                    slot: index,
                    tracked,
                    attribute,
                    approved,
                    replaces: batched.map(|(replaces, _)| replaces),
                });
            }
        }
    }

    /// Commits the slots `updates` still own. Returns the modifiers to ask about again, with
    /// their slot: no other slot took them over, or they counted on one that never came.
    fn commit_equipment_updates(
        &self,
        updates: &[EquipmentUpdate<'_>],
        previous: &[Vec<EquipmentModifier>],
        answers: EquipmentAnswers,
    ) -> Vec<(usize, u8, ModifierId)> {
        let mut map = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owned: Vec<bool> = updates
            .iter()
            .map(|update| Self::owns_equipment_slot(&map, update.slot, update.request))
            .collect();
        let listener_took = |index: usize, modifier: &EquipmentModifier| {
            let (attribute, id) = (modifier.attribute, &modifier.id);
            Self::listener_holds_modifier(&map, &updates[index], attribute, id)
                || self.set_since(modifier)
        };
        // Before anything is committed, as that sets modifiers too.
        let taken: Vec<bool> = answers
            .additions
            .iter()
            .map(|addition| listener_took(addition.slot, &addition.tracked))
            .collect();
        let mut applied: Vec<Vec<EquipmentModifier>> = vec![Vec::new(); updates.len()];
        for (index, kept) in answers.kept {
            applied[index].push(kept);
        }
        // A removal a plugin cancels stays tracked, so the next change can still take it off.
        for (index, previous, attribute, approval) in answers.removals {
            if !owned[index] || listener_took(index, &previous) {
                continue;
            }
            if let Some(approval) = approval {
                self.remove_approved_modifier(attribute, &previous.id, &approval);
            }
            if self
                .get_attribute_modifier(attribute, &previous.id)
                .is_some()
            {
                applied[index].push(previous);
            }
        }
        // Those a listener set meanwhile are not the old slot's to remove any more.
        let moved: Vec<(usize, EquipmentModifier)> = answers
            .moved
            .into_iter()
            .filter(|(index, moved)| !listener_took(*index, moved))
            .collect();
        let mut again = Vec::new();
        let mut committed = vec![false; answers.additions.len()];
        for (position, addition) in answers.additions.into_iter().enumerate() {
            let EquipmentAddition {
                slot: index,
                mut tracked,
                attribute,
                approved,
                replaces,
            } = addition;
            if !owned[index] {
                continue;
            }
            // The one it was to replace never came, so plugins answered about something else.
            if replaces.is_some_and(|replaces| !committed[replaces]) {
                applied[index].extend(
                    previous[index]
                        .iter()
                        .find(|previous| previous.is(tracked.attribute, &tracked.id))
                        .cloned(),
                );
                again.push((index, tracked.attribute, tracked.id));
                continue;
            }
            committed[position] = true;
            if taken[position] {
                tracked.installed =
                    approved.map(|modifier| modifier_value(modifier.amount, modifier.operation));
                applied[index].push(tracked);
                continue;
            }
            // A cancelled change may leave an amount these slots set in place; it stays
            // tracked. One they never set is not theirs to remove.
            let ours = approved.is_some()
                || previous.iter().zip(&owned).any(|(previous, owned)| {
                    *owned
                        && previous.iter().any(|previous| {
                            previous.installed.is_some()
                                && previous.is(tracked.attribute, &tracked.id)
                        })
                });
            if let Some(modifier) = approved {
                self.add_approved_modifier(attribute, modifier, false);
            }
            tracked.installed = self
                .get_attribute_modifier(attribute, &tracked.id)
                .filter(|_| ours)
                .map(|(amount, operation)| modifier_value(amount, operation));
            applied[index].push(tracked);
        }
        for ((update, owned), applied) in updates.iter().zip(&owned).zip(applied) {
            if *owned && let Some(entry) = map.get_mut(update.slot) {
                entry.modifiers = applied;
            }
        }

        again.extend(Self::keep_untaken_moves(&mut map, updates, &owned, moved));
        again
    }

    /// Leaves modifiers no other slot took over with their old slot, and returns them to be
    /// asked about again.
    fn keep_untaken_moves(
        map: &mut crate::entity::living::EquipmentModifierIds,
        updates: &[EquipmentUpdate<'_>],
        owned: &[bool],
        moved: Vec<(usize, EquipmentModifier)>,
    ) -> Vec<(usize, u8, ModifierId)> {
        let mut again = Vec::new();
        for (index, moved) in moved {
            let taken_over = map.values().any(|entry| {
                entry.modifiers.iter().any(|modifier| {
                    modifier.installed.is_some() && modifier.is(moved.attribute, &moved.id)
                })
            });
            if owned[index]
                && !taken_over
                && let Some(entry) = map.get_mut(updates[index].slot)
            {
                again.push((index, moved.attribute, moved.id.clone()));
                entry.modifiers.push(moved);
            }
        }
        again
    }

    /// Vanilla `ItemStack.forEachModifier`: the stack's own modifiers, then its enchantments'.
    fn equipment_modifiers(slot: &EquipmentSlot, stack: &ItemStack) -> Vec<DesiredModifier> {
        let mut desired = Vec::new();
        // A broken item gives nothing.
        if stack.is_empty() || stack.is_broken() {
            return desired;
        }
        let modifiers = stack.get_data_component::<AttributeModifiersImpl>();
        for item_mod in modifiers.iter().flat_map(|m| m.attribute_modifiers.iter()) {
            if !attribute_modifier_slot_matches(&item_mod.slot, slot) {
                continue;
            }
            desired.push((
                item_mod.r#type,
                Modifier {
                    id: item_mod.id.clone(),
                    amount: item_mod.amount,
                    operation: item_mod.operation,
                },
                AttributeCause::Item(AttributeItemCause::Equipment),
            ));
        }

        // Vanilla `EnchantmentAttributeEffect`: one modifier per slot, id suffixed with it.
        let enchantments = stack.get_data_component::<EnchantmentsImpl>();
        for (enchantment, level) in enchantments.iter().flat_map(|e| e.enchantment.iter()) {
            if !enchantment
                .slots
                .iter()
                .any(|enchantment_slot| attribute_modifier_slot_matches(enchantment_slot, slot))
            {
                continue;
            }
            for effect in enchantment.effects.attributes {
                desired.push((
                    effect.attribute,
                    EnchantmentHelper::attribute_modifier(
                        effect.id,
                        &effect.amount,
                        &effect.operation,
                        *level,
                        slot,
                    ),
                    AttributeCause::Item(AttributeItemCause::Enchantment),
                ));
            }
        }
        desired
    }

    /// Vanilla `refreshDirtyAttributes`: reports every attribute modified since the last refresh.
    pub(crate) fn refresh_dirty_attributes(&self, caller: &dyn EntityBase) {
        // Runs every tick, so the load before the swap keeps clean cache lines clean.
        let updated = StackList::<u8, ATTRIBUTE_COUNT>::collect(
            0,
            self.attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|(_, instance)| {
                    instance.updated.load(Ordering::Relaxed)
                        && instance.updated.swap(false, Ordering::Relaxed)
                })
                .map(|(id, _)| *id),
        );
        for &attribute in updated.iter() {
            self.on_attribute_updated(caller, attribute);
        }
        if let Some(mob) = caller.get_mob() {
            for &attribute in updated.iter() {
                mob.get_mob_entity().on_attribute_updated(attribute);
            }
        }
    }

    /// Vanilla `LivingEntity.onAttributeUpdated`. Scale is handled by `update_scale` every tick.
    fn on_attribute_updated(&self, caller: &dyn EntityBase, attribute: u8) {
        if let Some(behaviour) = get_attribute_behaviour(attribute) {
            behaviour.on_updated(self, caller);
        }
    }

    /// Vanilla `ServerEntity.sendDirtyEntityData` for attributes: sends the ones changed since
    /// the last call to the entity's viewers and, for a player, to itself.
    pub fn send_dirty_attributes(&self) {
        // One slot per attribute plus absorption, on the stack.
        let mut changed = StackList::<&'static Attributes, { ATTRIBUTE_COUNT + 1 }>::collect(
            &Attributes::ALL[0],
            self.attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|(_, instance)| {
                    instance.synced.load(Ordering::Relaxed)
                        && instance.synced.swap(false, Ordering::Relaxed)
                })
                .filter_map(|(id, _)| attributes_by_id(*id)),
        );
        // Bedrock also resyncs absorption, which it carries on `MAX_ABSORPTION`:
        // one list, Java sends its first `java_len` entries.
        let java_len = changed.len();
        if self.absorption_synced.load(Ordering::Relaxed)
            && self.absorption_synced.swap(false, Ordering::Relaxed)
            && !changed
                .iter()
                .any(|attribute| attribute.id == Attributes::MAX_ABSORPTION.id)
        {
            changed.push(&Attributes::MAX_ABSORPTION);
        }
        if changed.is_empty() {
            return;
        }
        let packets = || {
            (
                java_attribute_update(self, &changed[..java_len]),
                bedrock_attribute_update(self, &changed),
            )
        };
        let world = self.entity.world.load();
        let tracked = world
            .entity_tracker
            .get_tracked_entity(self.entity.entity_id);
        if let Some(tracked) = &tracked {
            let player = tracked.entity.get_player();
            if player.is_none() && !tracked.has_viewers() {
                return;
            }
            let (java, bedrock) = packets();
            if let Some(java) = &java {
                tracked.send_to_tracking_players(java, &world);
            }
            if let Some(bedrock) = &bedrock {
                tracked.send_to_paired_bedrock_viewers(bedrock);
            }
            if let Some(player) = player {
                send_to_self(player, java.as_ref(), bedrock.as_ref());
            }
        } else if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            let (java, bedrock) = packets();
            send_to_self(&player, java.as_ref(), bedrock.as_ref());
        }
    }

    /// Drops every modifier but those of active effects and restores the entity type's base
    /// value. `false` when a plugin cancels.
    ///
    /// Plugins are asked about the base value (`SetBase`, whose value they may change) and
    /// each modifier (`RemoveModifier`) before anything changes, so any veto leaves the
    /// attribute as it was. A reset that changes nothing asks nobody.
    pub fn reset_attribute(&self, attribute: &Attributes, cause: AttributeCause) -> bool {
        let default_base = self.default_attribute_base(attribute);
        // An active effect keeps its modifiers; effects end through their own removal.
        let effect_modifiers = self.effect_modifiers();
        let Some((old_base, modifiers)) = self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&attribute.id)
            .map(|instance| {
                (
                    instance.base_value,
                    instance
                        .modifiers
                        .iter()
                        .filter(|modifier| {
                            !effect_modifiers.iter().any(|&(owner, owned)| {
                                owner == attribute.id && owned == &*modifier.id
                            })
                        })
                        .map(|modifier| {
                            let seen = instance.modifier_revision(&modifier.id);
                            (modifier.id.clone(), seen)
                        })
                        .collect::<Vec<_>>(),
                )
            })
        else {
            // Vanilla `AttributeMap.getInstance` is null for attributes the type lacks.
            return true;
        };
        let base_unchanged = old_base.to_bits() == default_base.to_bits();
        if base_unchanged && modifiers.is_empty() {
            return true;
        }
        let base = if base_unchanged {
            default_base
        } else {
            let Some(base) = self.attribute_event(
                attribute,
                AttributeAction::SetBase,
                cause,
                default_base,
                None,
                Some(old_base),
            ) else {
                return false;
            };
            base
        };
        let mut approvals = Vec::with_capacity(modifiers.len());
        for (id, seen) in modifiers {
            // One a listener set since the reset began is not the reset's to remove.
            if self.modifier_set_since(attribute.id, &id, seen) {
                continue;
            }
            let Some(approval) = self.approve_modifier_removal(attribute, &id, cause) else {
                return false;
            };
            approvals.push((id, approval));
        }

        // An effect a listener started meanwhile keeps its modifiers too.
        let effect_modifiers = self.effect_modifiers();
        approvals.retain(|(id, _)| {
            !effect_modifiers
                .iter()
                .any(|&(owner, owned)| owner == attribute.id && owned == &**id)
        });
        let mut map = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(instance) = map.get_mut(&attribute.id) else {
            return true;
        };
        // A listener that set the base meanwhile wins over the reset's stale approval.
        if !base_unchanged && instance.base_value.to_bits() != old_base.to_bits() {
            return false;
        }
        if !base_unchanged {
            instance.base_value = base;
        }
        // Only the modifiers plugins were asked about: one a listener added or changed
        // meanwhile stays.
        for (id, approval) in &approvals {
            approval.commit(instance, id);
        }
        // Health and absorption get clamped like after any other change.
        instance.mark_dirty();
        drop(map);
        if attribute.id == Attributes::MOVEMENT_SPEED.id {
            self.powder_snow_slow_ticks.store(0, Ordering::Relaxed);
        }
        true
    }

    /// Queues every attribute for the next sync, for a client that dropped them.
    pub fn sync_all_attributes(&self) {
        for instance in self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
        {
            instance.synced.store(true, Ordering::Relaxed);
        }
    }

    pub fn get_attribute_value(&self, attribute: &Attributes) -> f64 {
        self.attributes.value(attribute)
    }

    /// The base value of `attribute`, or the type's default when the entity lacks it.
    pub fn get_attribute_base(&self, attribute: &Attributes) -> f64 {
        let map = self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(instance) = map.get(&attribute.id) {
            return instance.base_value;
        }
        drop(map);
        self.default_attribute_base(attribute)
    }

    /// The entity type's base value for `attribute`, or the attribute's own default.
    pub fn default_attribute_base(&self, attribute: &Attributes) -> f64 {
        self.entity
            .entity_type
            .attributes
            .iter()
            .find(|a| a.0.id == attribute.id)
            .map_or(attribute.default_value, |a| a.1)
    }

    /// Asks plugins about an attribute change: `None` when cancelled, else the value to use.
    fn attribute_event(
        &self,
        attribute: &Attributes,
        action: AttributeAction,
        cause: AttributeCause,
        value: f64,
        modifier: Option<(&str, ModifierOperation)>,
        old_value: Option<f64>,
    ) -> Option<f64> {
        let unchanged = Some(value);
        if self.loading_nbt.load(Ordering::Relaxed) {
            return unchanged;
        }
        let Some(attribute) = attributes_by_id(attribute.id) else {
            return unchanged;
        };
        let Some(event) = self.entity.world.load().plugin_event(|| {
            EntityAttributeChangeEvent::new(
                self.entity.entity_id,
                attribute,
                action,
                cause,
                value,
                modifier.map(|(id, _)| id.to_owned()),
                modifier.map(|(_, operation)| operation),
                old_value,
            )
        }) else {
            return unchanged;
        };
        (!event.cancelled).then_some(event.value)
    }

    /// Amount and operation of the modifier `id`, if the attribute has it.
    pub fn get_attribute_modifier(
        &self,
        attribute: &Attributes,
        id: &str,
    ) -> Option<(f64, ModifierOperation)> {
        self.attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&attribute.id)?
            .modifiers
            .iter()
            .find(|modifier| &*modifier.id == id)
            .map(|modifier| (modifier.amount, modifier.operation))
    }

    /// See [`AttributeInstance::modifier_revision`].
    pub(crate) fn modifier_revision(&self, attribute: u8, id: &str) -> Option<u64> {
        self.attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&attribute)?
            .modifier_revision(id)
    }

    /// Whether the modifier `id` was set since it had the revision `seen`, also to an equal
    /// value. One taken off since then does not count.
    pub(crate) fn modifier_set_since(&self, attribute: u8, id: &str, seen: Option<u64>) -> bool {
        let revision = self.modifier_revision(attribute, id);
        revision.is_some() && revision != seen
    }

    /// Adds `modifier`, replacing one with the same id, also one a listener just added; it
    /// stays saved if that one was. `false` when a plugin cancels.
    pub fn add_attribute_modifier(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
    ) -> bool {
        self.add_modifier_as(attribute, modifier, false, cause)
    }

    /// Like [`Self::add_attribute_modifier`], but creates an attribute the type lacks once
    /// plugins approve.
    pub fn add_or_create_attribute_modifier(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
    ) -> bool {
        let Some(modifier) = self.approve_modifier_add(attribute, modifier, cause) else {
            return false;
        };
        let base = self.default_attribute_base(attribute);
        self.attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(attribute.id)
            .or_insert_with(|| AttributeInstance::new(base))
            .add_or_update_modifier(modifier);
        true
    }

    /// Like [`Self::add_attribute_modifier`], and saved with the entity.
    pub fn add_permanent_attribute_modifier(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
    ) -> bool {
        self.add_modifier_as(attribute, modifier, true, cause)
    }

    fn add_modifier_as(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        permanent: bool,
        cause: AttributeCause,
    ) -> bool {
        // Vanilla `AttributeMap.getInstance` is null for attributes the type lacks.
        if !self.has_attribute(attribute) {
            return false;
        }
        let Some(modifier) = self.approve_modifier_add(attribute, modifier, cause) else {
            return false;
        };
        if permanent {
            self.add_approved_modifier(attribute, modifier, true);
        } else if let Some(instance) = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&attribute.id)
        {
            instance.add_or_update_modifier(modifier);
        }
        true
    }

    /// Vanilla `/attribute ... modifier add`: adds a saved modifier only if the id is free.
    /// `None` when the id is taken, also by a listener meanwhile; `Some(false)` when a plugin
    /// cancels.
    pub fn add_new_permanent_attribute_modifier(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
    ) -> Option<bool> {
        if self
            .get_attribute_modifier(attribute, &modifier.id)
            .is_some()
        {
            return None;
        }
        let Some(modifier) = self.approve_modifier_add(attribute, modifier, cause) else {
            return Some(false);
        };
        let mut map = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(instance) = map.get_mut(&attribute.id) else {
            return Some(false);
        };
        if instance.modifiers.iter().any(|m| m.id == modifier.id) {
            return None;
        }
        instance.add_or_replace_permanent_modifier(modifier);
        Some(true)
    }

    /// Adds an effect's modifier without asking plugins, like before attribute events.
    // TODO: effects ask plugins once the effect rework retires effects in two phases.
    pub(crate) fn add_effect_modifier(&self, attribute: &Attributes, modifier: Modifier) {
        self.add_approved_modifier(attribute, modifier, true);
    }

    /// Removes an effect's modifier without asking plugins, see [`Self::add_effect_modifier`].
    pub(crate) fn remove_effect_modifier(&self, attribute: &Attributes, id: &str) {
        if let Some(instance) = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&attribute.id)
        {
            instance.remove_modifier(id);
        }
    }

    /// Whether the entity's type has `attribute` at all.
    #[must_use]
    pub fn has_attribute(&self, attribute: &Attributes) -> bool {
        self.attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&attribute.id)
    }

    /// Asks plugins about adding `modifier`, without adding it yet: `None` when a plugin
    /// cancels, else the modifier with the approved amount, for [`Self::add_approved_modifier`].
    pub(crate) fn approve_modifier_add(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
    ) -> Option<Modifier> {
        let old = self.get_attribute_modifier(attribute, &modifier.id);
        self.approve_modifier_over(attribute, modifier, cause, old)
    }

    /// Like [`Self::approve_modifier_add`], with the modifier it replaces.
    fn approve_modifier_over(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
        old: Option<(f64, ModifierOperation)>,
    ) -> Option<Modifier> {
        // Re-adding the same modifier changes no value, so plugins are not asked, also when it
        // is no longer saved.
        if old.map(|(amount, operation)| modifier_value(amount, operation))
            == Some(modifier_value(modifier.amount, modifier.operation))
        {
            return Some(modifier);
        }
        let amount = self.attribute_event(
            attribute,
            AttributeAction::AddModifier,
            cause,
            modifier.amount,
            Some((&modifier.id, modifier.operation)),
            old.map(|(amount, _)| amount),
        )?;
        Some(Modifier { amount, ..modifier })
    }

    /// Adds a modifier [`Self::approve_modifier_add`] approved, without asking again.
    pub(crate) fn add_approved_modifier(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        permanent: bool,
    ) {
        if let Some(instance) = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&attribute.id)
        {
            if permanent {
                instance.add_or_replace_permanent_modifier(modifier);
            } else {
                instance.add_or_replace_modifier(modifier);
            }
        }
    }

    /// Adds `spec` when `enabled`, replacing one with the same id like vanilla's remove and
    /// add, else removes it. `false` when a plugin cancels.
    ///
    /// A listener toggling the same modifier meanwhile wins over this call, so callers store
    /// the state behind the modifier first.
    pub fn toggle_modifier(
        &self,
        spec: &ModifierSpec,
        enabled: bool,
        cause: AttributeCause,
    ) -> bool {
        self.toggle_modifier_amount(spec, enabled.then_some(spec.amount), cause)
    }

    /// Like [`Self::toggle_modifier`], but keeps one with the same id: for the callers that
    /// check vanilla `hasModifier` first.
    pub fn toggle_missing_modifier(
        &self,
        spec: &ModifierSpec,
        enabled: bool,
        cause: AttributeCause,
    ) -> bool {
        if enabled
            && self
                .get_attribute_modifier(spec.attribute, spec.id)
                .is_some()
        {
            self.supersede_toggle(spec);
            return true;
        }
        self.toggle_modifier(spec, enabled, cause)
    }

    /// Adds `spec` with `amount`, or removes it for `None`. `false` when a plugin cancels.
    pub(super) fn toggle_modifier_amount(
        &self,
        spec: &ModifierSpec,
        amount: Option<f64>,
        cause: AttributeCause,
    ) -> bool {
        self.supersede_toggle(spec);
        // Already as asked: no modifier to build, no plugin event.
        let current = self.get_attribute_modifier(spec.attribute, spec.id);
        // An equal modifier that should be saved, or no longer, still changes that, without an
        // event or resync.
        if current.map(|(amount, operation)| modifier_value(amount, operation))
            == amount.map(|amount| modifier_value(amount, spec.operation))
            && (amount.is_none() || spec.permanent == self.is_permanent_modifier(spec))
        {
            return true;
        }
        let request = NEXT_TOGGLE.fetch_add(1, Ordering::Relaxed);
        self.pending_toggles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(PendingToggle {
                attribute: spec.attribute.id,
                id: spec.id,
                request,
            });
        let Some(amount) = amount else {
            let approval = self.approve_modifier_removal(spec.attribute, spec.id, cause);
            return self.commit_toggle(request, || {
                approval.is_some_and(|approval| {
                    self.remove_approved_modifier(spec.attribute, spec.id, &approval)
                        || self
                            .get_attribute_modifier(spec.attribute, spec.id)
                            .is_none()
                })
            });
        };
        // Vanilla `AttributeMap.getInstance` is null for attributes the type lacks.
        let approved = self
            .has_attribute(spec.attribute)
            .then(|| self.approve_modifier_add(spec.attribute, spec.modifier(amount), cause))
            .flatten();
        self.commit_toggle(request, || {
            approved.is_some_and(|modifier| {
                self.add_approved_modifier(spec.attribute, modifier, spec.permanent);
                true
            })
        })
    }

    /// Takes over from a toggle of `spec` still asking plugins, also when nothing changes.
    fn supersede_toggle(&self, spec: &ModifierSpec) {
        self.pending_toggles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|toggle| toggle.attribute != spec.attribute.id || toggle.id != spec.id);
    }

    /// Ends the toggle `request` with `commit`, or with nothing when a newer one took over.
    fn commit_toggle(&self, request: u64, commit: impl FnOnce() -> bool) -> bool {
        // Held for the commit, so a newer toggle starts after it.
        let mut toggles = self
            .pending_toggles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = toggles.iter().position(|toggle| toggle.request == request) else {
            return true;
        };
        toggles.swap_remove(index);
        commit()
    }

    fn is_permanent_modifier(&self, spec: &ModifierSpec) -> bool {
        self.attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&spec.attribute.id)
            .is_some_and(|instance| {
                instance
                    .permanent_modifiers
                    .iter()
                    .any(|id| &**id == spec.id)
            })
    }

    /// `false` when the attribute does not have it, a plugin cancels, or a listener replaced it
    /// before the removal.
    pub fn remove_attribute_modifier(
        &self,
        attribute: &Attributes,
        id: &str,
        cause: AttributeCause,
    ) -> bool {
        if self.get_attribute_modifier(attribute, id).is_none() {
            return false;
        }
        let Some(approval) = self.approve_modifier_removal(attribute, id, cause) else {
            return false;
        };
        // A listener that removed it meanwhile did the removal, not this call.
        approval.0.is_some() && self.remove_approved_modifier(attribute, id, &approval)
    }

    /// Asks plugins whether the modifier `id` may go, without removing it yet: `None` when a
    /// plugin cancels. Lets a caller resolve every veto before it commits a change that takes
    /// several modifiers with it, like an effect ending.
    pub(crate) fn approve_modifier_removal(
        &self,
        attribute: &Attributes,
        id: &str,
        cause: AttributeCause,
    ) -> Option<ApprovedRemoval> {
        let revision = self.modifier_revision(attribute.id, id);
        let Some((amount, operation)) = self.get_attribute_modifier(attribute, id) else {
            return Some(ApprovedRemoval(None));
        };
        self.attribute_event(
            attribute,
            AttributeAction::RemoveModifier,
            cause,
            amount,
            Some((id, operation)),
            Some(amount),
        )?;
        Some(ApprovedRemoval(revision))
    }

    /// Removes the modifier `id` [`Self::approve_modifier_removal`] approved, without asking
    /// again. One a listener replaced meanwhile stays, and the result is then `false`.
    pub(crate) fn remove_approved_modifier(
        &self,
        attribute: &Attributes,
        id: &str,
        approval: &ApprovedRemoval,
    ) -> bool {
        if approval.0.is_none() {
            return true;
        }
        let removed = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&attribute.id)
            .is_some_and(|instance| approval.commit(instance, id));
        // A removed powder snow slow is set again on the next tick, like vanilla does.
        if removed && attribute.id == Attributes::MOVEMENT_SPEED.id && id == POWDER_SNOW_SLOW.id {
            self.powder_snow_slow_ticks.store(0, Ordering::Relaxed);
        }
        removed
    }

    /// Sets the base value, inserting the attribute if needed. `false` when a plugin cancels,
    /// or a listener set another value meanwhile, which then stays.
    pub fn set_attribute_base(
        &self,
        attribute: &Attributes,
        new_base: f64,
        cause: AttributeCause,
    ) -> bool {
        let old = self.get_attribute_base(attribute);
        let new_base = if old.to_bits() == new_base.to_bits() {
            new_base
        } else {
            let Some(value) = self.attribute_event(
                attribute,
                AttributeAction::SetBase,
                cause,
                new_base,
                None,
                Some(old),
            ) else {
                return false;
            };
            value
        };
        let mut map = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(inst) = map.get_mut(&attribute.id) {
            let current = inst.base_value.to_bits();
            if current == new_base.to_bits() {
                return true;
            }
            if current != old.to_bits() {
                return false;
            }
            inst.base_value = new_base;
            inst.mark_dirty();
        } else {
            let ai = AttributeInstance::new(new_base);
            ai.mark_dirty();
            map.insert(attribute.id, ai);
        }
        true
    }
}

fn send_to_self(
    player: &Player,
    java: Option<&JeUpdateAttributes>,
    bedrock: Option<&BeUpdateAttributes>,
) {
    match player.client.as_ref() {
        ClientPlatform::Java(client) => {
            if let Some(java) = java {
                client.try_send_packet(java);
            }
        }
        ClientPlatform::Bedrock(client) => {
            if let Some(bedrock) = bedrock
                && let Ok(data) = client.serialize_packet(bedrock)
            {
                player.client.try_enqueue_packet_data(data);
            }
        }
        ClientPlatform::SimulatedPlayer(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use crate::entity::ai::test_support;
    use std::sync::Arc;

    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;

    use super::*;
    use crate::plugin::api::events::EventPriority;
    use crate::plugin::api::events::entity::AttributeMobCause;
    use crate::plugin::{BoxFuture, EventRwHandler, Payload};
    use crate::server::Server;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Listener<F>(F);

    impl<E: Payload, F: Fn(&mut E) + Send + Sync> EventRwHandler<E> for Listener<F> {
        fn handle<'a>(&'a self, _server: &'a Arc<Server>, event: &'a mut E) -> BoxFuture<'a, ()> {
            Box::pin(async move { (self.0)(event) })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn enchantment_attributes_follow_the_slot_they_are_held_in() -> TestResult {
        use pumpkin_data::Enchantment;
        use pumpkin_data::item::Item;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = test_support::living(&world, &EntityType::PLAYER);
        let mut pickaxe = ItemStack::new(1, &Item::DIAMOND_PICKAXE);
        pickaxe.add_enchantment(&Enchantment::EFFICIENCY, 3);
        let mining = &Attributes::MINING_EFFICIENCY;

        living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, pickaxe.clone())]);
        // Vanilla `EnchantmentAttributeEffect.makeId`; Efficiency III gives 3² + 1.
        assert_eq!(
            living.get_attribute_modifier(mining, "minecraft:enchantment.efficiency/mainhand"),
            Some((10.0, ModifierOperation::AddValue))
        );

        // Efficiency only counts in the main hand.
        living.apply_equipment_attribute_modifiers(&[
            (EquipmentSlot::MAIN_HAND, ItemStack::EMPTY.clone()),
            (EquipmentSlot::OFF_HAND, pickaxe),
        ]);
        assert_eq!(
            living.get_attribute_value(mining).to_bits(),
            0.0f64.to_bits()
        );

        // Vanilla `AttributeMap.getInstance` is null for an attribute the type lacks.
        let zombie = test_support::living(&world, &EntityType::ZOMBIE);
        zombie.apply_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::DIAMOND_SWORD),
        )]);
        assert!(
            !zombie
                .attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&Attributes::ATTACK_SPEED.id)
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_attributes_carry_current_health_and_absorption() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = test_support::living(&world, &EntityType::PIG);
        living.health.store(4.0);
        living.set_absorption(2.0);
        // A changed amount is queued for the next Bedrock sync.
        assert!(living.absorption_synced.swap(false, Ordering::Relaxed));
        let attributes = [
            &Attributes::MAX_HEALTH,
            &Attributes::MAX_ABSORPTION,
            &Attributes::ARMOR,
        ];

        let packet = bedrock_attribute_update(&living, &attributes).ok_or("no packet")?;
        let health = &packet.attribute_list[0];
        assert_eq!(health.name, "minecraft:health");
        assert_eq!(health.current_value.to_bits(), 4.0f32.to_bits());
        assert_eq!(health.max_value.to_bits(), 10.0f32.to_bits());
        let absorption = &packet.attribute_list[1];
        assert_eq!(absorption.name, "minecraft:absorption");
        assert_eq!(absorption.current_value.to_bits(), 2.0f32.to_bits());
        // Armor is Java-only.
        assert_eq!(packet.attribute_list.len(), 2);

        // Health above a lowered max is sent capped at that max.
        living.health.store(30.0);
        let packet = bedrock_attribute_update(&living, &attributes).ok_or("no packet")?;
        assert_eq!(
            packet.attribute_list[0].current_value.to_bits(),
            10.0f32.to_bits()
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_listener_changing_the_slot_mid_update_keeps_its_modifiers_tracked() -> TestResult {
        use pumpkin_data::Enchantment;
        use pumpkin_data::item::Item;
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let mut axe = ItemStack::new(1, &Item::IRON_AXE);
        axe.add_enchantment(&Enchantment::EFFICIENCY, 3);
        let (inner, nested) = (living.clone(), AtomicBool::new(false));
        // While the sword is asked about, a listener puts the axe in the same slot.
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.attribute.id == Attributes::ATTACK_DAMAGE.id
                    && matches!(event.action, AttributeAction::AddModifier)
                    && !nested.swap(true, Ordering::Relaxed)
                {
                    inner.apply_equipment_attribute_modifiers(&[(
                        EquipmentSlot::MAIN_HAND,
                        axe.clone(),
                    )]);
                }
            })),
            EventPriority::Normal,
            None,
        );
        let mining = &Attributes::MINING_EFFICIENCY;
        let damage = &Attributes::ATTACK_DAMAGE;
        let base_damage = living.get_attribute_value(damage);

        living.apply_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::DIAMOND_SWORD),
        )]);
        assert!(
            living
                .get_attribute_modifier(mining, "minecraft:enchantment.efficiency/mainhand")
                .is_some()
        );

        // The newer update owns the slot, so taking the item off removes all of it.
        living.apply_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            ItemStack::EMPTY.clone(),
        )]);
        assert_eq!(
            living.get_attribute_value(mining).to_bits(),
            0.0f64.to_bits()
        );
        assert_eq!(
            living.get_attribute_value(damage).to_bits(),
            base_damage.to_bits()
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_nested_update_of_a_later_slot_wins_over_the_batch() -> TestResult {
        use pumpkin_data::item::Item;
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let (inner, nested) = (living.clone(), AtomicBool::new(false));
        // While the main hand is asked about, a listener empties the off hand.
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if matches!(event.action, AttributeAction::AddModifier)
                    && !nested.swap(true, Ordering::Relaxed)
                {
                    inner.apply_equipment_attribute_modifiers(&[(
                        EquipmentSlot::OFF_HAND,
                        ItemStack::EMPTY.clone(),
                    )]);
                }
            })),
            EventPriority::Normal,
            None,
        );

        let current = living.apply_equipment_attribute_modifiers(&[
            (
                EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::DIAMOND_SWORD),
            ),
            (
                EquipmentSlot::OFF_HAND,
                ItemStack::new(1, &Item::DIAMOND_SWORD),
            ),
        ]);
        assert_eq!(current, [true, false]);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reset_keeps_the_modifiers_of_active_effects() -> TestResult {
        use pumpkin_data::effect::StatusEffect;
        use pumpkin_data::potion::Effect;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = test_support::living(&world, &EntityType::PLAYER);
        let speed = &Attributes::MOVEMENT_SPEED;
        living.add_effect(Effect::new(&StatusEffect::SPEED, 200, 0));
        living.add_permanent_attribute_modifier(
            speed,
            Modifier {
                id: "test:command".into(),
                amount: 1.0,
                operation: ModifierOperation::AddValue,
            },
            AttributeCause::Command,
        );

        assert!(living.reset_attribute(speed, AttributeCause::Plugin));
        assert!(
            living
                .get_attribute_modifier(speed, "test:command")
                .is_none()
        );
        assert!(
            living
                .get_attribute_modifier(speed, "minecraft:effect.speed")
                .is_some()
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reset_keeps_the_modifier_of_an_effect_a_listener_starts() -> TestResult {
        use pumpkin_data::effect::StatusEffect;
        use pumpkin_data::potion::Effect;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let speed = &Attributes::MOVEMENT_SPEED;
        let id = "minecraft:effect.speed";
        living.add_permanent_attribute_modifier(
            speed,
            Modifier {
                id: id.into(),
                amount: 1.0,
                operation: ModifierOperation::AddValue,
            },
            AttributeCause::Command,
        );
        living.set_attribute_base(speed, 0.5, AttributeCause::Command);
        let inner = living.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if matches!(event.action, AttributeAction::SetBase) {
                    inner.add_effect(Effect::new(&StatusEffect::SPEED, 200, 0));
                }
            })),
            EventPriority::Normal,
            None,
        );

        assert!(living.reset_attribute(speed, AttributeCause::Plugin));
        assert!(living.get_attribute_modifier(speed, id).is_some());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_nested_update_of_an_earlier_slot_wins_over_the_batch() -> TestResult {
        use pumpkin_data::item::Item;
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let (inner, nested) = (living.clone(), AtomicBool::new(false));
        // While the helmet is asked about, the main hand already committed; a listener empties it.
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.attribute.id == Attributes::ARMOR.id
                    && matches!(event.action, AttributeAction::AddModifier)
                    && !nested.swap(true, Ordering::Relaxed)
                {
                    inner.apply_equipment_attribute_modifiers(&[(
                        EquipmentSlot::MAIN_HAND,
                        ItemStack::EMPTY.clone(),
                    )]);
                }
            })),
            EventPriority::Normal,
            None,
        );

        let current = living.apply_equipment_attribute_modifiers(&[
            (
                EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::DIAMOND_SWORD),
            ),
            (
                EquipmentSlot::HEAD,
                ItemStack::new(1, &Item::DIAMOND_HELMET),
            ),
        ]);
        assert_eq!(current, [false, true]);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn plugins_can_cancel_and_change_every_attribute_action() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        server.plugin_manager.register_blocking(
            Arc::new(Listener(|event: &mut EntityAttributeChangeEvent| {
                match (event.action, event.cause) {
                    (
                        AttributeAction::AddModifier | AttributeAction::RemoveModifier,
                        AttributeCause::Mob(AttributeMobCause::Behavior),
                    ) => {
                        event.cancelled = true;
                    }
                    (AttributeAction::SetBase, AttributeCause::Command) => event.value = 7.0,
                    (AttributeAction::AddModifier, AttributeCause::Plugin) => event.value = 0.5,
                    _ => {}
                }
            })),
            EventPriority::Normal,
            None,
        );
        let living = test_support::living(&world, &EntityType::PIG);
        let modifier = || Modifier {
            id: "test:boost".into(),
            amount: 0.1,
            operation: ModifierOperation::AddValue,
        };
        let speed = &Attributes::MOVEMENT_SPEED;

        assert!(!living.add_attribute_modifier(
            speed,
            modifier(),
            AttributeCause::Mob(AttributeMobCause::Behavior)
        ));
        assert!(living.get_attribute_modifier(speed, "test:boost").is_none());

        assert!(living.add_attribute_modifier(speed, modifier(), AttributeCause::Plugin));
        assert_eq!(
            living.get_attribute_modifier(speed, "test:boost"),
            Some((0.5, ModifierOperation::AddValue))
        );
        assert!(!living.remove_attribute_modifier(
            speed,
            "test:boost",
            AttributeCause::Mob(AttributeMobCause::Behavior)
        ));
        assert!(living.get_attribute_modifier(speed, "test:boost").is_some());
        assert!(living.remove_attribute_modifier(speed, "test:boost", AttributeCause::Plugin));
        assert!(living.get_attribute_modifier(speed, "test:boost").is_none());

        assert!(living.set_attribute_base(&Attributes::MAX_HEALTH, 20.0, AttributeCause::Command));
        assert_eq!(
            living.get_attribute_base(&Attributes::MAX_HEALTH).to_bits(),
            7.0f64.to_bits()
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_missing_modifier_toggle_keeps_another_amount() -> TestResult {
        const BOOST: ModifierSpec = ModifierSpec::new(
            &Attributes::MOVEMENT_SPEED,
            "test:boost",
            0.1,
            ModifierOperation::AddValue,
        );
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = test_support::living(&world, &EntityType::PIG);
        let amount = || {
            living
                .get_attribute_modifier(BOOST.attribute, BOOST.id)
                .map(|(amount, _)| amount)
        };
        let cause = AttributeCause::Mob(AttributeMobCause::Behavior);
        living.add_attribute_modifier(
            BOOST.attribute,
            BOOST.modifier(0.5),
            AttributeCause::Command,
        );

        assert!(living.toggle_missing_modifier(&BOOST, true, cause));
        assert_eq!(amount(), Some(0.5));
        assert!(living.toggle_modifier(&BOOST, true, cause));
        assert_eq!(amount(), Some(0.1));
        assert!(living.toggle_missing_modifier(&BOOST, false, cause));
        assert_eq!(amount(), None);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_join_restores_the_main_hand_without_asking_plugins() -> TestResult {
        use pumpkin_data::item::Item;
        use pumpkin_inventory::Inventory;
        use pumpkin_nbt::compound::NbtCompound;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "JoinTest")?;
        player.inventory.set_stack(
            usize::from(player.inventory.get_selected_slot()),
            ItemStack::new(1, &Item::DIAMOND_SWORD),
        );
        let mut nbt = NbtCompound::new();
        EntityBase::write_nbt(player.as_ref(), &mut nbt);

        // `Server::add_player` reads the save before the player is in the world.
        world.players.store(Arc::new(Vec::new()));
        let asked = Arc::new(AtomicU64::new(0));
        let count = asked.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |_: &mut EntityAttributeChangeEvent| {
                count.fetch_add(1, Ordering::Relaxed);
            })),
            EventPriority::Normal,
            None,
        );
        let living = &player.living_entity;
        let bare = living.get_attribute_value(&Attributes::ATTACK_DAMAGE);
        player.read_nbt_non_mut(&nbt);
        let restored = living.get_attribute_value(&Attributes::ATTACK_DAMAGE);
        assert!(restored > bare);

        world.add_player(&player)?;
        living.apply_current_equipment_attribute_modifiers();
        player.tick(&server);
        assert_eq!(
            living
                .get_attribute_value(&Attributes::ATTACK_DAMAGE)
                .to_bits(),
            restored.to_bits()
        );
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn durability_changes_keep_a_rewritten_or_vetoed_equipment_modifier() -> TestResult {
        use pumpkin_data::item::Item;
        use std::sync::atomic::{AtomicU8, AtomicUsize};

        const REWRITE: u8 = 0;
        const VETO: u8 = 1;
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let asked = Arc::new(AtomicUsize::new(0));
        let mode = Arc::new(AtomicU8::new(REWRITE));
        let (counter, listener_mode) = (asked.clone(), mode.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.cause != AttributeCause::Item(AttributeItemCause::Equipment)
                    || event.attribute.id != Attributes::ATTACK_DAMAGE.id
                {
                    return;
                }
                counter.fetch_add(1, Ordering::Relaxed);
                if listener_mode.load(Ordering::Relaxed) == REWRITE {
                    event.value = 1.0;
                } else {
                    event.cancelled = true;
                }
            })),
            EventPriority::Normal,
            None,
        );
        let damage = &Attributes::ATTACK_DAMAGE;

        for listener in [REWRITE, VETO] {
            mode.store(listener, Ordering::Relaxed);
            asked.store(0, Ordering::Relaxed);
            let living = test_support::living(&world, &EntityType::PLAYER);
            let base = living.get_attribute_value(damage);
            let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
            living
                .apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, sword.clone())]);
            assert_eq!(asked.load(Ordering::Relaxed), 1);
            let expected = if listener == REWRITE {
                base + 1.0
            } else {
                base
            };
            assert_eq!(
                living.get_attribute_value(damage).to_bits(),
                expected.to_bits()
            );

            sword.set_damage(10);
            living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, sword)]);
            assert_eq!(asked.load(Ordering::Relaxed), 1);
            assert_eq!(
                living.get_attribute_value(damage).to_bits(),
                expected.to_bits()
            );
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn durability_changes_keep_equipment_modifiers_without_asking_again() -> TestResult {
        use pumpkin_data::item::Item;
        use std::sync::atomic::AtomicUsize;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.cause == AttributeCause::Item(AttributeItemCause::Equipment) {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            })),
            EventPriority::Normal,
            None,
        );
        let living = test_support::living(&world, &EntityType::PLAYER);
        let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        let damage = &Attributes::ATTACK_DAMAGE;

        living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, sword.clone())]);
        let equipped = asked.load(Ordering::Relaxed);
        assert!(equipped > 0);
        let value = living.get_attribute_value(damage);

        sword.set_damage(10);
        living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, sword)]);
        assert_eq!(asked.load(Ordering::Relaxed), equipped);
        assert_eq!(
            living.get_attribute_value(damage).to_bits(),
            value.to_bits()
        );

        // Taking it off still removes them, each asked about once.
        living.apply_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            ItemStack::EMPTY.clone(),
        )]);
        assert_eq!(asked.load(Ordering::Relaxed), 2 * equipped);
        assert!(living.get_attribute_value(damage) < value);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_vetoed_equipment_modifier_leaves_one_the_slot_never_set() -> TestResult {
        use pumpkin_data::item::Item;
        use std::sync::atomic::AtomicBool;

        const ID: &str = "minecraft:base_attack_damage";
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let veto = Arc::new(AtomicBool::new(true));
        let vetoing = veto.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                event.cancelled = vetoing.load(Ordering::Relaxed)
                    && event.cause == AttributeCause::Item(AttributeItemCause::Equipment)
                    && matches!(event.action, AttributeAction::AddModifier);
            })),
            EventPriority::Normal,
            None,
        );
        let damage = &Attributes::ATTACK_DAMAGE;
        let hold = |living: &LivingEntity, stack: ItemStack| {
            living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, stack)]);
        };
        let modifier = |living: &LivingEntity| {
            living
                .get_attribute_modifier(damage, ID)
                .map(|(amount, _)| amount)
        };

        let living = test_support::living(&world, &EntityType::PLAYER);
        let foreign = Modifier {
            id: ID.into(),
            amount: 2.0,
            operation: ModifierOperation::AddValue,
        };
        living.add_permanent_attribute_modifier(damage, foreign, AttributeCause::Command);
        hold(&living, ItemStack::new(1, &Item::DIAMOND_SWORD));
        hold(&living, ItemStack::EMPTY.clone());
        assert_eq!(modifier(&living), Some(2.0));

        // One the slot did set goes with the item, also after a veto kept it for the next one.
        let living = test_support::living(&world, &EntityType::PLAYER);
        veto.store(false, Ordering::Relaxed);
        hold(&living, ItemStack::new(1, &Item::DIAMOND_SWORD));
        let sword = modifier(&living);
        assert!(sword.is_some());
        veto.store(true, Ordering::Relaxed);
        hold(&living, ItemStack::new(1, &Item::IRON_AXE));
        assert_eq!(modifier(&living), sword);
        hold(&living, ItemStack::EMPTY.clone());
        assert_eq!(modifier(&living), None);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_listener_changing_the_sprint_wins_over_the_change_it_is_asked_about() -> TestResult {
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let armed = Arc::new(AtomicBool::new(false));
        let (inner, nested) = (living.clone(), armed.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if nested.swap(false, Ordering::Relaxed) {
                    inner.set_sprinting(!matches!(event.action, AttributeAction::AddModifier));
                }
            })),
            EventPriority::Normal,
            None,
        );
        let boosted = || {
            living
                .get_attribute_modifier(&Attributes::MOVEMENT_SPEED, "minecraft:sprinting")
                .is_some()
        };

        armed.store(true, Ordering::Relaxed);
        living.set_sprinting(true);
        assert!(!living.entity.is_sprinting());
        assert!(!boosted());

        living.set_sprinting(true);
        assert!(boosted());
        armed.store(true, Ordering::Relaxed);
        living.set_sprinting(false);
        assert!(living.entity.is_sprinting());
        assert!(boosted());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancelled_modifier_creates_no_attribute() -> TestResult {
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let veto = Arc::new(AtomicBool::new(true));
        let vetoing = veto.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                event.cancelled = vetoing.load(Ordering::Relaxed);
            })),
            EventPriority::Normal,
            None,
        );
        let living = test_support::living(&world, &EntityType::PIG);
        let damage = &Attributes::ATTACK_DAMAGE;
        assert!(!living.has_attribute(damage));
        let add = || {
            let modifier = Modifier {
                id: "test:boost".into(),
                amount: 3.0,
                operation: ModifierOperation::AddValue,
            };
            living.add_or_create_attribute_modifier(damage, modifier, AttributeCause::Plugin)
        };

        assert!(!add());
        assert!(!living.has_attribute(damage));
        veto.store(false, Ordering::Relaxed);
        assert!(add());
        assert_eq!(
            living.get_attribute_value(damage).to_bits(),
            (damage.default_value + 3.0).to_bits()
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mob_state_a_listener_changes_keeps_its_modifier_in_step() -> TestResult {
        use crate::entity::Entity;
        use crate::entity::mob::{Mob, shulker::ShulkerEntity};
        use crate::entity::passive::rabbit::RabbitEntity;
        use pumpkin_data::entity_variant::RabbitVariant;
        use pumpkin_util::math::vector3::Vector3;
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let entity = |kind| Entity::new(world.clone(), Vector3::new(0.5, 64.0, 0.5), kind);
        let shulker = ShulkerEntity::new(entity(&EntityType::SHULKER));
        let rabbit = RabbitEntity::new(entity(&EntityType::RABBIT));
        shulker.set_raw_peek(100);
        let (peeking, bunny) = (shulker.clone(), rabbit.clone());
        let (peeked, tamed) = (AtomicBool::new(false), AtomicBool::new(false));
        // Closing or turning evil is undone while its modifier is asked about.
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.attribute.id == Attributes::ARMOR.id
                    && matches!(event.action, AttributeAction::AddModifier)
                    && !peeked.swap(true, Ordering::Relaxed)
                {
                    peeking.set_raw_peek(30);
                }
                if event.attribute.id == Attributes::ATTACK_DAMAGE.id
                    && !tamed.swap(true, Ordering::Relaxed)
                {
                    bunny.set_variant(RabbitVariant::Brown);
                }
            })),
            EventPriority::Normal,
            None,
        );

        shulker.set_raw_peek(0);
        assert_eq!(shulker.get_raw_peek(), 30);
        let armor = &shulker.get_mob_entity().living_entity;
        assert_eq!(
            armor.get_attribute_value(&Attributes::ARMOR).to_bits(),
            armor.get_attribute_base(&Attributes::ARMOR).to_bits()
        );

        rabbit.set_variant(RabbitVariant::Evil);
        assert_eq!(rabbit.get_variant(), RabbitVariant::Brown);
        let damage = &rabbit.get_mob_entity().living_entity;
        assert_eq!(
            damage
                .get_attribute_value(&Attributes::ATTACK_DAMAGE)
                .to_bits(),
            damage
                .get_attribute_base(&Attributes::ATTACK_DAMAGE)
                .to_bits()
        );
        server.shutdown().await;
        Ok(())
    }

    const HAND_MODIFIER: &str = "test:hand";

    /// A stick giving `amount` armor in either hand, always under the same id.
    fn hand_item(amount: f64) -> ItemStack {
        hand_item_with_id(HAND_MODIFIER, amount)
    }

    fn hand_item_with_id(id: &'static str, amount: f64) -> ItemStack {
        hand_item_with_ids(&[id], amount)
    }

    fn hand_item_with_ids(ids: &[&'static str], amount: f64) -> ItemStack {
        use pumpkin_data::AttributeModifierSlot;
        use pumpkin_data::data_component_impl::{Modifier as ItemModifier, ModifierDisplay};

        let mut stack = ItemStack::new(1, &pumpkin_data::item::Item::STICK);
        stack.set_data_component(AttributeModifiersImpl {
            attribute_modifiers: ids
                .iter()
                .map(|&id| ItemModifier {
                    r#type: &Attributes::ARMOR,
                    id: id.into(),
                    amount,
                    operation: ModifierOperation::AddValue,
                    slot: AttributeModifierSlot::Hand,
                    display: ModifierDisplay::Default,
                })
                .collect::<Vec<_>>()
                .into(),
        });
        stack
    }

    fn hold(living: &LivingEntity, main: &ItemStack, off: &ItemStack) {
        living.apply_equipment_attribute_modifiers(&[
            (EquipmentSlot::MAIN_HAND, main.clone()),
            (EquipmentSlot::OFF_HAND, off.clone()),
        ]);
    }

    fn hand_modifier(living: &LivingEntity) -> Option<f64> {
        living
            .get_attribute_modifier(&Attributes::ARMOR, HAND_MODIFIER)
            .map(|(amount, _)| amount)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_modifier_for_both_hands_moves_with_its_item() -> TestResult {
        use std::sync::atomic::AtomicUsize;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |_: &mut EntityAttributeChangeEvent| {
                counter.fetch_add(1, Ordering::Relaxed);
            })),
            EventPriority::Normal,
            None,
        );
        let living = test_support::living(&world, &EntityType::PLAYER);
        let (item, empty) = (hand_item(4.0), ItemStack::EMPTY.clone());
        hold(&living, &empty, &item);
        // To the main hand and back: nothing changes, so plugins are not asked.
        hold(&living, &item, &empty);
        assert_eq!(hand_modifier(&living), Some(4.0));
        hold(&living, &empty, &item);
        assert_eq!(hand_modifier(&living), Some(4.0));
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        hold(&living, &empty, &empty);
        assert_eq!(hand_modifier(&living), None);

        // Two items with the same id: like vanilla, the later slot wins.
        let other = hand_item(6.0);
        hold(&living, &item, &other);
        assert_eq!(hand_modifier(&living), Some(6.0));
        hold(&living, &other, &item);
        assert_eq!(hand_modifier(&living), Some(4.0));
        hold(&living, &empty, &empty);
        assert_eq!(hand_modifier(&living), None);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_moved_modifier_never_outlives_its_item() -> TestResult {
        use std::sync::atomic::AtomicU8;

        const IDLE: u8 = 0;
        const VETO: u8 = 1;
        const EMPTY_MAIN_HAND: u8 = 2;
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let mode = Arc::new(AtomicU8::new(IDLE));
        let (inner, next) = (living.clone(), mode.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(
                move |event: &mut EntityAttributeChangeEvent| match next
                    .swap(IDLE, Ordering::Relaxed)
                {
                    VETO => event.cancelled = true,
                    EMPTY_MAIN_HAND => {
                        inner.apply_equipment_attribute_modifiers(&[(
                            EquipmentSlot::MAIN_HAND,
                            ItemStack::EMPTY.clone(),
                        )]);
                    }
                    _ => {}
                },
            )),
            EventPriority::Normal,
            None,
        );
        let (item, other, empty) = (hand_item(4.0), hand_item(6.0), ItemStack::EMPTY.clone());

        // A veto keeps the old amount, which the main hand then owns.
        hold(&living, &empty, &item);
        mode.store(VETO, Ordering::Relaxed);
        hold(&living, &other, &empty);
        assert_eq!(hand_modifier(&living), Some(4.0));
        hold(&living, &empty, &empty);
        assert_eq!(hand_modifier(&living), None);

        // A listener empties the main hand before the modifier moved there.
        hold(&living, &empty, &item);
        mode.store(EMPTY_MAIN_HAND, Ordering::Relaxed);
        hold(&living, &other, &empty);
        assert_eq!(hand_modifier(&living), None);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_transient_modifier_replacing_a_permanent_one_is_not_saved() -> TestResult {
        const BOOST: ModifierSpec = ModifierSpec::new(
            &Attributes::ARMOR,
            HAND_MODIFIER,
            4.0,
            ModifierOperation::AddValue,
        );
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let saved = |living: &LivingEntity| {
            crate::entity::attributes::pack_attributes(living)
                .iter()
                .filter_map(|tag| tag.extract_compound())
                .any(|attribute| attribute.get_list("modifiers").is_some())
        };
        // Another amount than the item's, and the same one.
        for amount in [2.0, 4.0] {
            let living = test_support::living(&world, &EntityType::PLAYER);
            let command = || {
                living.add_permanent_attribute_modifier(
                    &Attributes::ARMOR,
                    BOOST.modifier(amount),
                    AttributeCause::Command,
                );
                assert!(saved(&living));
            };
            command();
            hold(&living, &hand_item(4.0), ItemStack::EMPTY);
            assert_eq!(hand_modifier(&living), Some(4.0));
            assert!(!saved(&living));

            command();
            living.toggle_modifier(&BOOST, true, AttributeCause::Unknown);
            assert_eq!(hand_modifier(&living), Some(4.0));
            assert!(!saved(&living));
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vetoed_modifiers_trading_hands_after_a_removal_settle() -> TestResult {
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = test_support::living(&world, &EntityType::PLAYER);
        let veto = Arc::new(AtomicBool::new(false));
        let vetoing = veto.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                event.cancelled = vetoing.load(Ordering::Relaxed);
            })),
            EventPriority::Normal,
            None,
        );
        let (item, other) = (hand_item(4.0), hand_item_with_id("test:other", 6.0));
        let armor = living.get_attribute_value(&Attributes::ARMOR);
        hold(&living, &item, &other);
        for id in [HAND_MODIFIER, "test:other"] {
            living.remove_attribute_modifier(&Attributes::ARMOR, id, AttributeCause::Command);
        }
        veto.store(true, Ordering::Relaxed);
        hold(&living, &other, &item);
        assert_eq!(
            living.get_attribute_value(&Attributes::ARMOR).to_bits(),
            armor.to_bits()
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_later_slot_wins_a_shared_id_and_is_asked_about_what_it_replaces() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                log.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((event.old_value, event.value));
            })),
            EventPriority::Normal,
            None,
        );
        let (four, six, empty) = (hand_item(4.0), hand_item(6.0), ItemStack::EMPTY.clone());
        // The six moves over from the main hand, or was in the off hand already.
        for from_main in [true, false] {
            let living = test_support::living(&world, &EntityType::PLAYER);
            if from_main {
                hold(&living, &six, &empty);
            } else {
                hold(&living, &empty, &six);
            }
            asked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            hold(&living, &four, &six);
            assert_eq!(hand_modifier(&living), Some(6.0));
            assert_eq!(
                *asked
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                [(Some(6.0), 4.0), (Some(4.0), 6.0)]
            );
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_moved_modifier_keeps_what_a_plugin_decided() -> TestResult {
        use std::sync::atomic::AtomicUsize;

        for veto in [false, true] {
            let folder = tempfile::tempdir()?;
            let server = test_support::server(&folder).await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            let asked = Arc::new(AtomicUsize::new(0));
            let counter = asked.clone();
            server.plugin_manager.register_blocking(
                Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                    if counter.fetch_add(1, Ordering::Relaxed) == 0 {
                        event.value = 1.0;
                        event.cancelled = veto;
                    }
                })),
                EventPriority::Normal,
                None,
            );
            let living = test_support::living(&world, &EntityType::PLAYER);
            let (item, empty) = (hand_item(4.0), ItemStack::EMPTY.clone());
            let decided = (!veto).then_some(1.0);
            hold(&living, &item, &empty);
            hold(&living, &empty, &item);
            assert_eq!(hand_modifier(&living), decided);
            hold(&living, &item, &empty);
            assert_eq!(hand_modifier(&living), decided);
            assert_eq!(asked.load(Ordering::Relaxed), 1);

            // Taken off and put on again, it is a new request.
            hold(&living, &empty, &empty);
            assert_eq!(hand_modifier(&living), None);
            hold(&living, &item, &empty);
            assert_eq!(hand_modifier(&living), Some(4.0));
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answer_about_a_slot_that_never_commits_is_asked_again() -> TestResult {
        use pumpkin_data::item::Item;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        // The off hand asks for another amount than the main hand, and for the same one.
        for amount in [8.0, 6.0] {
            let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
            living.add_attribute_modifier(
                &Attributes::ARMOR,
                Modifier {
                    id: HAND_MODIFIER.into(),
                    amount: 4.0,
                    operation: ModifierOperation::AddValue,
                },
                AttributeCause::Unknown,
            );
            let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (inner, log) = (living.clone(), asked.clone());
            server.plugin_manager.register_blocking(
                Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                    if event.entity_id != inner.entity.entity_id {
                        return;
                    }
                    if event.modifier_id.as_deref() == Some(HAND_MODIFIER) {
                        log.lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push((event.old_value, event.value));
                    } else if event.attribute.id == Attributes::ARMOR.id {
                        // The boots come last: both hands are answered, none is committed.
                        inner.apply_equipment_attribute_modifiers(&[(
                            EquipmentSlot::MAIN_HAND,
                            ItemStack::EMPTY.clone(),
                        )]);
                    }
                })),
                EventPriority::Normal,
                None,
            );
            let current = living.apply_equipment_attribute_modifiers(&[
                (EquipmentSlot::MAIN_HAND, hand_item(6.0)),
                (EquipmentSlot::OFF_HAND, hand_item(amount)),
                (EquipmentSlot::FEET, ItemStack::new(1, &Item::DIAMOND_BOOTS)),
            ]);
            assert_eq!(current, [false, true, true]);
            assert_eq!(hand_modifier(&living), Some(amount));
            let asked = asked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            assert_eq!(asked.last(), Some(&(Some(4.0), amount)));

            living.apply_equipment_attribute_modifiers(&[(
                EquipmentSlot::OFF_HAND,
                ItemStack::EMPTY.clone(),
            )]);
            assert_eq!(hand_modifier(&living), None);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_changed_slot_takes_a_shared_id_back() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (four, six, empty) = (hand_item(4.0), hand_item(6.0), ItemStack::EMPTY.clone());

        // The off hand's item goes while the main hand's only wears down.
        let living = test_support::living(&world, &EntityType::PLAYER);
        hold(&living, &four, &six);
        assert_eq!(hand_modifier(&living), Some(6.0));
        hold(&living, &four, &empty);
        assert_eq!(hand_modifier(&living), Some(4.0));
        hold(&living, &empty, &empty);
        assert_eq!(hand_modifier(&living), None);

        // Only the main hand's item wears down.
        hold(&living, &four, &six);
        living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, four.clone())]);
        assert_eq!(hand_modifier(&living), Some(4.0));

        // Only the main hand's item goes: vanilla removes by id, also the off hand's.
        hold(&living, &four, &six);
        living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, empty)]);
        assert_eq!(hand_modifier(&living), None);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn asking_again_leaves_a_vetoed_removal_alone() -> TestResult {
        use pumpkin_data::item::Item;
        use std::sync::atomic::AtomicUsize;

        const OLD: &str = "test:old";
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let removals = Arc::new(AtomicUsize::new(0));
        let (inner, counter) = (living.clone(), removals.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                match event.modifier_id.as_deref() {
                    Some(OLD) if matches!(event.action, AttributeAction::RemoveModifier) => {
                        event.cancelled = counter.fetch_add(1, Ordering::Relaxed) == 0;
                    }
                    Some(OLD | HAND_MODIFIER) => {}
                    // The boots come last and empty the main hand.
                    _ => {
                        inner.apply_equipment_attribute_modifiers(&[(
                            EquipmentSlot::MAIN_HAND,
                            ItemStack::EMPTY.clone(),
                        )]);
                    }
                }
            })),
            EventPriority::Normal,
            None,
        );
        let old = || living.get_attribute_modifier(&Attributes::ARMOR, OLD);

        hold(&living, ItemStack::EMPTY, &hand_item_with_id(OLD, 2.0));
        living.apply_equipment_attribute_modifiers(&[
            (EquipmentSlot::MAIN_HAND, hand_item(6.0)),
            (EquipmentSlot::OFF_HAND, hand_item(8.0)),
            (EquipmentSlot::FEET, ItemStack::new(1, &Item::DIAMOND_BOOTS)),
        ]);
        assert_eq!(hand_modifier(&living), Some(8.0));
        assert!(old().is_some());
        assert_eq!(removals.load(Ordering::Relaxed), 1);

        // The next change asks again.
        hold(&living, ItemStack::EMPTY, ItemStack::EMPTY);
        assert!(old().is_none());
        assert_eq!(hand_modifier(&living), None);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slot_taken_over_asks_about_no_further_modifiers() -> TestResult {
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        const FIRST: &str = "test:first";
        const SECOND: &str = "test:second";
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let (take_over, asked) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicUsize::new(0)),
        );
        let (inner, armed, counter) = (living.clone(), take_over.clone(), asked.clone());
        let item = hand_item_with_ids(&[FIRST, SECOND], 2.0);
        let back = item.clone();
        // Asked about the first modifier, a listener undoes the change of the slot.
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.modifier_id.as_deref() == Some(SECOND) {
                    counter.fetch_add(1, Ordering::Relaxed);
                } else if armed.swap(false, Ordering::Relaxed) {
                    let stack = match event.action {
                        AttributeAction::RemoveModifier => back.clone(),
                        _ => ItemStack::EMPTY.clone(),
                    };
                    inner.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, stack)]);
                }
            })),
            EventPriority::Normal,
            None,
        );
        let put = |stack: &ItemStack| {
            living.apply_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, stack.clone())])
        };
        let second = || living.get_attribute_modifier(&Attributes::ARMOR, SECOND);

        assert_eq!(put(&item), [false]);
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        assert!(second().is_none());

        assert_eq!(put(&item), [true]);
        assert!(second().is_some());
        asked.store(0, Ordering::Relaxed);
        take_over.store(true, Ordering::Relaxed);
        assert_eq!(put(ItemStack::EMPTY), [false]);
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        assert!(second().is_some());
        server.shutdown().await;
        Ok(())
    }

    /// Asked about `action` in the main hand, a listener puts `amount` in the off hand. The
    /// main hand changes from `before` to `after`; returns how often the shared id was asked
    /// about.
    async fn off_hand_taken_by_a_listener(
        action: AttributeAction,
        amount: f64,
        [before, after]: [&ItemStack; 2],
    ) -> Result<usize, Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let (armed, asked) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
        );
        let (inner, listening, counter) = (living.clone(), armed.clone(), asked.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.modifier_id.as_deref() == Some(HAND_MODIFIER) {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
                if event.action == action && listening.swap(false, Ordering::Relaxed) {
                    inner.apply_equipment_attribute_modifiers(&[(
                        EquipmentSlot::OFF_HAND,
                        hand_item(amount),
                    )]);
                }
            })),
            EventPriority::Normal,
            None,
        );
        let put = |slot: EquipmentSlot, stack: &ItemStack| {
            living.apply_equipment_attribute_modifiers(&[(slot, stack.clone())]);
        };
        put(EquipmentSlot::MAIN_HAND, before);
        asked.store(0, Ordering::Relaxed);
        armed.store(true, Ordering::Relaxed);
        put(EquipmentSlot::MAIN_HAND, after);
        assert_eq!(hand_modifier(&living), Some(amount));
        let count = asked.load(Ordering::Relaxed);

        // It goes with the off hand's item, not with the main hand's next change.
        if after.is_empty() {
            put(EquipmentSlot::MAIN_HAND, ItemStack::EMPTY);
            assert_eq!(hand_modifier(&living), Some(amount));
        }
        put(EquipmentSlot::OFF_HAND, ItemStack::EMPTY);
        assert_eq!(hand_modifier(&living), None);
        server.shutdown().await;
        Ok(count)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_removal_leaves_what_a_listener_put_in_another_slot() -> TestResult {
        let item = hand_item(4.0);
        // The same value as the one removed, and another.
        for amount in [4.0, 6.0] {
            let change = [&item, ItemStack::EMPTY];
            off_hand_taken_by_a_listener(AttributeAction::RemoveModifier, amount, change).await?;
        }
        // Taken before the main hand's was asked about: only the off hand asks.
        let item = hand_item_with_ids(&["test:first", HAND_MODIFIER], 4.0);
        let change = [&item, ItemStack::EMPTY];
        let asked =
            off_hand_taken_by_a_listener(AttributeAction::RemoveModifier, 6.0, change).await?;
        assert_eq!(asked, 1);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_addition_leaves_what_a_listener_put_in_another_slot() -> TestResult {
        let item = hand_item(4.0);
        let change = [ItemStack::EMPTY, &item];
        off_hand_taken_by_a_listener(AttributeAction::AddModifier, 6.0, change).await?;
        let item = hand_item_with_ids(&["test:first", HAND_MODIFIER], 4.0);
        let change = [ItemStack::EMPTY, &item];
        let asked = off_hand_taken_by_a_listener(AttributeAction::AddModifier, 6.0, change).await?;
        assert_eq!(asked, 1);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_base_value_a_listener_sets_wins_over_the_change_it_is_asked_about() -> TestResult {
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = Arc::new(test_support::living(&world, &EntityType::PIG));
        let armed = Arc::new(AtomicBool::new(true));
        let (inner, listening) = (living.clone(), armed.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if listening.swap(false, Ordering::Relaxed) {
                    assert!(inner.set_attribute_base(
                        event.attribute,
                        30.0,
                        AttributeCause::Plugin
                    ));
                }
            })),
            EventPriority::Normal,
            None,
        );
        // The second attribute is one a pig lacks, so the listener creates it.
        for attribute in [&Attributes::MAX_HEALTH, &Attributes::ATTACK_DAMAGE] {
            let set = |value| living.set_attribute_base(attribute, value, AttributeCause::Command);
            let base = || living.get_attribute_base(attribute).to_bits();
            armed.store(true, Ordering::Relaxed);
            assert!(!set(20.0));
            assert_eq!(base(), 30.0f64.to_bits());
            // Asked again without the listener, or for the value it sets, it succeeds.
            assert!(set(20.0));
            assert_eq!(base(), 20.0f64.to_bits());
            armed.store(true, Ordering::Relaxed);
            assert!(set(30.0));
            assert_eq!(base(), 30.0f64.to_bits());
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adding_a_saved_modifier_again_keeps_it_saved() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let armor = &Attributes::ARMOR;
        let modifier = |amount| Modifier {
            id: "test:boost".into(),
            amount,
            operation: ModifierOperation::AddValue,
        };
        for add in [
            LivingEntity::add_attribute_modifier,
            // What a Wasm plugin's call does.
            LivingEntity::add_or_create_attribute_modifier,
        ] {
            let living = test_support::living(&world, &EntityType::PLAYER);
            let saved = || {
                living
                    .attributes
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&armor.id)
                    .is_some_and(|instance| !instance.permanent_modifiers.is_empty())
            };
            // A new one is not saved.
            assert!(add(&living, armor, modifier(2.0), AttributeCause::Plugin));
            assert!(!saved());
            living.add_permanent_attribute_modifier(armor, modifier(2.0), AttributeCause::Command);
            // The same amount, and another.
            for amount in [2.0, 4.0] {
                assert!(add(
                    &living,
                    armor,
                    modifier(amount),
                    AttributeCause::Plugin
                ));
                assert!(saved());
                assert_eq!(
                    living.get_attribute_modifier(armor, "test:boost"),
                    Some((amount, ModifierOperation::AddValue))
                );
            }
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reset_leaves_a_modifier_a_listener_changes_before_its_turn() -> TestResult {
        use std::sync::atomic::AtomicBool;

        const FIRST: &str = "test:first";
        const SECOND: &str = "test:second";
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let armor = &Attributes::ARMOR;
        let modifier = |id: &'static str, amount| Modifier {
            id: id.into(),
            amount,
            operation: ModifierOperation::AddValue,
        };
        // Changed while the base value is asked about, and while the first modifier is.
        for action in [AttributeAction::SetBase, AttributeAction::RemoveModifier] {
            let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
            living.set_attribute_base(armor, 5.0, AttributeCause::Command);
            for id in [FIRST, SECOND] {
                living.add_attribute_modifier(armor, modifier(id, 1.0), AttributeCause::Command);
            }
            let asked = Arc::new(AtomicBool::new(false));
            let (inner, second_asked) = (living.clone(), asked.clone());
            server.plugin_manager.register_blocking(
                Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                    if event.entity_id != inner.entity.entity_id
                        || event.action == AttributeAction::AddModifier
                    {
                        return;
                    }
                    if event.modifier_id.as_deref() == Some(SECOND) {
                        second_asked.store(true, Ordering::Relaxed);
                    } else if event.action == action {
                        let changed = modifier(SECOND, 2.0);
                        inner.add_attribute_modifier(armor, changed, AttributeCause::Plugin);
                    }
                })),
                EventPriority::Normal,
                None,
            );

            assert!(living.reset_attribute(armor, AttributeCause::Plugin));
            assert!(living.get_attribute_modifier(armor, FIRST).is_none());
            assert_eq!(
                living.get_attribute_modifier(armor, SECOND),
                Some((2.0, ModifierOperation::AddValue))
            );
            assert!(!asked.load(Ordering::Relaxed));
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slots_applied_together_go_in_vanilla_order() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        // Several times, as the stored equipment has a random order.
        for _ in 0..16 {
            let living = test_support::living(&world, &EntityType::ZOMBIE);
            for (slot, amount) in [
                (EquipmentSlot::OFF_HAND, 6.0),
                (EquipmentSlot::MAIN_HAND, 4.0),
            ] {
                living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .put(&slot, hand_item(amount));
            }
            living.apply_current_equipment_attribute_modifiers();
            assert_eq!(hand_modifier(&living), Some(6.0));
        }
        // The answers keep the caller's order: a listener empties the main hand.
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let inner = living.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.old_value == Some(4.0) {
                    inner.apply_equipment_attribute_modifiers(&[(
                        EquipmentSlot::MAIN_HAND,
                        ItemStack::EMPTY.clone(),
                    )]);
                }
            })),
            EventPriority::Normal,
            None,
        );
        let current = living.apply_equipment_attribute_modifiers(&[
            (EquipmentSlot::OFF_HAND, hand_item(6.0)),
            (EquipmentSlot::MAIN_HAND, hand_item(4.0)),
        ]);
        assert_eq!(current, [true, false]);
        assert_eq!(hand_modifier(&living), Some(6.0));
        server.shutdown().await;
        Ok(())
    }

    /// Puts a listener on the server that sets `living`'s hand modifier to the amount in the
    /// returned cell, once, at the next attribute change.
    fn listener_setting_the_hand_modifier(
        server: &Server,
        living: &Arc<LivingEntity>,
    ) -> Arc<std::sync::Mutex<Option<f64>>> {
        let next = Arc::new(std::sync::Mutex::new(None));
        let (inner, armed) = (living.clone(), next.clone());
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |_: &mut EntityAttributeChangeEvent| {
                let amount: Option<f64> = armed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(amount) = amount {
                    let modifier = Modifier {
                        id: HAND_MODIFIER.into(),
                        amount,
                        operation: ModifierOperation::AddValue,
                    };
                    let armor = &Attributes::ARMOR;
                    inner.add_attribute_modifier(armor, modifier, AttributeCause::Plugin);
                }
            })),
            EventPriority::Normal,
            None,
        );
        next
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_removal_leaves_an_equal_modifier_a_listener_sets() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let armor = &Attributes::ARMOR;
        for reset in [false, true] {
            let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
            let next = listener_setting_the_hand_modifier(&server, &living);
            let arm = || {
                *next
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(4.0);
            };
            let remove = || {
                if reset {
                    living.reset_attribute(armor, AttributeCause::Plugin)
                } else {
                    living.remove_attribute_modifier(armor, HAND_MODIFIER, AttributeCause::Command)
                }
            };
            let modifier = Modifier {
                id: HAND_MODIFIER.into(),
                amount: 4.0,
                operation: ModifierOperation::AddValue,
            };
            living.add_attribute_modifier(armor, modifier, AttributeCause::Command);
            arm();
            assert_eq!(remove(), reset);
            assert_eq!(hand_modifier(&living), Some(4.0));
            // Set before its turn, while the base value is asked about.
            if reset {
                living.set_attribute_base(armor, 5.0, AttributeCause::Command);
                arm();
                assert!(remove());
                assert_eq!(hand_modifier(&living), Some(4.0));
            }
            assert!(remove());
            assert_eq!(hand_modifier(&living), None);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn equipment_leaves_a_modifier_a_listener_sets_itself() -> TestResult {
        use std::sync::atomic::AtomicUsize;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let removals = Arc::new(AtomicUsize::new(0));
        let counter = removals.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.modifier_id.as_deref() == Some(HAND_MODIFIER)
                    && event.action == AttributeAction::RemoveModifier
                {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            })),
            EventPriority::Normal,
            None,
        );
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let empty = ItemStack::EMPTY;
        let one = hand_item(4.0);
        // The listener acts while this one's first modifier is asked about.
        let two = hand_item_with_ids(&["test:first", HAND_MODIFIER], 4.0);
        for (item, asked) in [(&one, 1), (&two, 0)] {
            for amount in [4.0, 6.0] {
                removals.store(0, Ordering::Relaxed);
                let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
                let next = listener_setting_the_hand_modifier(&server, &living);
                let arm = || {
                    *next
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(amount);
                };

                // Taken off: it stays, also with the slot's next change.
                hold(&living, item, empty);
                arm();
                hold(&living, empty, empty);
                assert_eq!(hand_modifier(&living), Some(amount));
                hold(&living, empty, empty);
                assert_eq!(hand_modifier(&living), Some(amount));
                assert_eq!(removals.load(Ordering::Relaxed), asked);
            }
        }

        // Put on: the listener's amount wins, and goes with the item like in vanilla.
        let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
        let next = listener_setting_the_hand_modifier(&server, &living);
        let arm = || {
            *next
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(6.0);
        };
        arm();
        hold(&living, &one, empty);
        assert_eq!(hand_modifier(&living), Some(6.0));
        hold(&living, empty, empty);
        assert_eq!(hand_modifier(&living), None);

        // Moved to the other hand with another amount, which the listener replaces.
        hold(&living, &one, empty);
        arm();
        hold(&living, empty, &hand_item(8.0));
        assert_eq!(hand_modifier(&living), Some(6.0));
        hold(&living, empty, empty);
        assert_eq!(hand_modifier(&living), None);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slot_is_asked_about_what_a_listener_set_before_it() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        // Asked about the hand modifier the first time, the listener sets it to six, and
        // cancels the change itself if told to.
        for veto in [false, true] {
            let living = Arc::new(test_support::living(&world, &EntityType::PLAYER));
            if veto {
                hold(&living, &hand_item(4.0), ItemStack::EMPTY);
            }
            let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (inner, log) = (living.clone(), asked.clone());
            server.plugin_manager.register_blocking(
                Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                    if event.entity_id != inner.entity.entity_id
                        || event.cause == AttributeCause::Plugin
                    {
                        return;
                    }
                    let first = {
                        let mut log = log
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        log.push((event.action, event.old_value));
                        log.len() == 1
                    };
                    if first {
                        event.cancelled = veto;
                        inner.add_attribute_modifier(
                            &Attributes::ARMOR,
                            Modifier {
                                id: HAND_MODIFIER.into(),
                                amount: 6.0,
                                operation: ModifierOperation::AddValue,
                            },
                            AttributeCause::Plugin,
                        );
                    }
                })),
                EventPriority::Normal,
                None,
            );
            let asked = || {
                asked
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            };
            let add = AttributeAction::AddModifier;
            if veto {
                // Moved to the off hand: the main hand does not take the listener's off.
                hold(&living, ItemStack::EMPTY, &hand_item(8.0));
                assert_eq!(hand_modifier(&living), Some(6.0));
                assert_eq!(asked(), [(add, Some(4.0))]);
            } else {
                // The off hand comes after the listener and replaces its six.
                hold(&living, &hand_item(4.0), &hand_item(8.0));
                assert_eq!(hand_modifier(&living), Some(8.0));
                assert_eq!(asked(), [(add, None), (add, Some(6.0))]);
            }
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn equipment_is_published_unless_a_listener_published_a_newer_stack() -> TestResult {
        use std::sync::atomic::AtomicBool;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        // The listener only applies modifiers again, or puts another stack in the slot.
        for replaces in [false, true] {
            let living = Arc::new(test_support::living(&world, &EntityType::ZOMBIE));
            let (inner, armed) = (living.clone(), AtomicBool::new(true));
            server.plugin_manager.register_blocking(
                Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                    if event.entity_id != inner.entity.entity_id
                        || !armed.swap(false, Ordering::Relaxed)
                    {
                        return;
                    }
                    if replaces {
                        inner.send_equipment_changes(&[(EquipmentSlot::MAIN_HAND, hand_item(6.0))]);
                    } else {
                        inner.apply_current_equipment_attribute_modifiers();
                    }
                })),
                EventPriority::Normal,
                None,
            );
            let item = hand_item(4.0);
            living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .put(&EquipmentSlot::MAIN_HAND, item.clone());
            living.send_equipment_changes(&[(EquipmentSlot::MAIN_HAND, item.clone())]);
            let expected = if replaces { hand_item(6.0) } else { item };
            assert!(
                living
                    .reported_equipment(&EquipmentSlot::MAIN_HAND)
                    .is_some_and(|stack| stack.are_equal(&expected))
            );
            let amount = if replaces { 6.0 } else { 4.0 };
            assert_eq!(hand_modifier(&living), Some(amount));
        }
        server.shutdown().await;
        Ok(())
    }
}
