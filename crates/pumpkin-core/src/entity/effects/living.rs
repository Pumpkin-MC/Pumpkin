//! Status effects on a living entity: adding, merging, ticking, syncing and saving them.

use crate::entity::player::Player;
use crate::plugin::api::events::entity::AttributeCause;
use pumpkin_protocol::bedrock::client::CMobEffect;
use pumpkin_protocol::java::client::play::CRemoveMobEffect;
use pumpkin_util::version::JavaMinecraftVersion;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

use pumpkin_data::attributes::Attributes;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::particle::Particle;
use pumpkin_data::potion::Effect;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::ClientPacket;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::MetadataSerializer;
use pumpkin_protocol::ser::{NetworkWriteExt, WritingError};
use pumpkin_util::stack_list::StackList;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    MobEffect, bedrock_remove_effect_packet, effect_update_packets, get_mob_effect,
    read_hidden_effects, strength, write_hidden_effects,
};
use crate::entity::attributes::{ApprovedRemoval, Modifier};
use crate::entity::living::LivingEntity;
use crate::entity::{EntityBase, EntityBehavior, NBTStorage, NBTStorageInit};
use crate::plugin::api::events::entity::entity_potion_effect::{
    EffectAction, EffectCause, EntityPotionEffectEvent,
};

/// Vanilla `MobEffect.AMBIENT_ALPHA`, `floor(38.25)`: ambient effect particles are faint.
const AMBIENT_ALPHA: u8 = 38;

#[derive(Clone)]
struct EffectParticle {
    particle_id: VarInt,
    color: Option<i32>,
}

#[derive(Clone)]
struct EffectParticles(Vec<EffectParticle>);

impl MetadataSerializer for EffectParticles {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        let count = i32::try_from(self.0.len())
            .map_err(|_| WritingError::Message("Too many effect particles".into()))?;
        writer.write_var_int(&VarInt(count))?;
        for particle in &self.0 {
            writer.write_var_int(&particle.particle_id)?;
            if let Some(color) = particle.color {
                writer.write_i32(color)?;
            }
        }
        Ok(())
    }
}

impl EffectParticle {
    fn from_effect(effect: &Effect) -> Self {
        effect.effect_type.particle.map_or_else(
            || Self {
                particle_id: VarInt(Particle::EntityEffect as i32),
                color: Some(
                    (u32::from(if effect.ambient {
                        AMBIENT_ALPHA
                    } else {
                        u8::MAX
                    }) << 24
                        | effect.effect_type.color as u32) as i32,
                ),
            },
            |particle| Self {
                particle_id: VarInt(particle as i32),
                color: None,
            },
        )
    }
}

/// The wither and the ender dragon: no status effect takes hold.
pub struct RefusesEffects;

impl EntityBehavior for RefusesEffects {
    fn accepts_effects(&self) -> bool {
        false
    }
}

/// Who an instant effect came from: the potion or cloud, and who threw or placed it.
#[derive(Clone, Copy)]
pub struct EffectSource<'a> {
    pub direct: &'a dyn EntityBase,
    pub owner: Option<&'a dyn EntityBase>,
}

pub const INFINITE_DURATION: i32 = -1;

const EFFECT_RESEND_INTERVAL: i32 = 600;
/// How many effect types exist: the capacity of the per-tick list of active ones.
const EFFECT_COUNT: usize = StatusEffect::ALL.len();

/// Which version of each effect is active, for queued Bedrock pairing packets and vetoed
/// bad omen conversions.
///
/// Replacing or removing an effect bumps its generation, which makes anything keyed by the old
/// one stale. Bumped and read under `active_effects`.
pub struct PairingGenerations([AtomicU32; EFFECT_COUNT]);

impl PairingGenerations {
    #[must_use]
    pub const fn new() -> Self {
        Self([const { AtomicU32::new(0) }; EFFECT_COUNT])
    }

    fn slot(&self, effect_type: &StatusEffect) -> Option<&AtomicU32> {
        self.0.get(usize::from(effect_type.id))
    }

    #[must_use]
    pub fn get(&self, effect_type: &StatusEffect) -> u32 {
        self.slot(effect_type)
            .map_or(0, |generation| generation.load(Relaxed))
    }

    fn bump(&self, effect_type: &StatusEffect) {
        if let Some(generation) = self.slot(effect_type) {
            generation.fetch_add(1, Relaxed);
        }
    }

    fn bump_all(&self) {
        for generation in &self.0 {
            generation.fetch_add(1, Relaxed);
        }
    }
}

impl Default for PairingGenerations {
    fn default() -> Self {
        Self::new()
    }
}

struct MergedEffect {
    active: Effect,
    changed: bool,
    added: bool,
}

const fn is_shorter_duration_than(effect: &Effect, other: &Effect) -> bool {
    effect.duration != INFINITE_DURATION
        && (effect.duration < other.duration || other.duration == INFINITE_DURATION)
}

/// `chain` holds the active effect followed by its hidden effects.
fn update_effect(chain: &mut Vec<Effect>, index: usize, take_over: &Effect) -> bool {
    let mut changed = false;
    if take_over.amplifier > chain[index].amplifier {
        if is_shorter_duration_than(take_over, &chain[index]) {
            let hidden = chain[index].clone();
            chain.insert(index + 1, hidden);
        }
        chain[index].amplifier = take_over.amplifier;
        chain[index].duration = take_over.duration;
        changed = true;
    } else if is_shorter_duration_than(&chain[index], take_over) {
        if take_over.amplifier == chain[index].amplifier {
            chain[index].duration = take_over.duration;
            changed = true;
        } else if index + 1 == chain.len() {
            chain.push(take_over.clone());
        } else {
            update_effect(chain, index + 1, take_over);
        }
    }

    let effect = &mut chain[index];
    if (!take_over.ambient && effect.ambient) || changed {
        effect.ambient = take_over.ambient;
        changed = true;
    }
    if take_over.show_particles != effect.show_particles {
        effect.show_particles = take_over.show_particles;
        changed = true;
    }
    if take_over.show_icon != effect.show_icon {
        effect.show_icon = take_over.show_icon;
        changed = true;
    }
    changed
}

/// Whether an effect lasting `duration` runs out within `ticks`; never for an infinite one.
#[must_use]
pub const fn ends_within(duration: i32, ticks: i32) -> bool {
    duration != INFINITE_DURATION && duration <= ticks
}

const fn has_remaining_duration(effect: &Effect) -> bool {
    effect.duration == INFINITE_DURATION || effect.duration > 0
}

const fn tick_down_duration(effect: &mut Effect) {
    if effect.duration > 0 {
        effect.duration -= 1;
    }
}

/// Effect attribute modifiers plugins approved, to add with the effect.
type EffectModifiers = Vec<(&'static Attributes, Modifier)>;

/// An effect plugins approved removing, as it was then, with its modifiers' approvals.
type ApprovedEffectRemoval = (Effect, Vec<ApprovedRemoval>);

/// What one effect does this tick, decided under the `active_effects` lock.
enum TickStep {
    Expired,
    /// Its tick behaviour is due, with this amplifier.
    Apply(&'static dyn MobEffect, u8),
    /// Counted down already.
    Counted(CountDown),
}

/// An effect counted down one tick.
enum CountDown {
    /// `resend` every `EFFECT_RESEND_INTERVAL`; `expired` once it ran out.
    Done {
        resend: Option<Effect>,
        expired: bool,
    },
    /// Ran out with a queued weaker effect that takes over if plugins allow.
    Takeover { current: Effect, next: Effect },
}

/// How often a takeover asks plugins again when its queue changed meanwhile.
const TAKEOVER_ATTEMPTS: u8 = 3;

/// What [`LivingEntity::take_over`] did.
enum TakeOver {
    /// The downgraded effect, a resend and whether it expired; `None` when it went away.
    Done(Option<(Option<Effect>, Option<Effect>, bool)>),
    /// The queue's head is no longer the candidate plugins approved.
    HeadChanged { current: Effect, next: Effect },
}

/// Whether two effects are the same instance, as far as an approval is concerned.
const fn same_effect(a: &Effect, b: &Effect) -> bool {
    a.duration == b.duration
        && a.amplifier == b.amplifier
        && a.ambient == b.ambient
        && a.show_particles == b.show_particles
        && a.show_icon == b.show_icon
}

/// Counts `effect_type` and its queue down one tick, under both effect locks. `None` when
/// it is not active.
fn count_down_locked(
    effects: &mut FxHashMap<&'static StatusEffect, Effect>,
    hidden_effects: &mut FxHashMap<&'static StatusEffect, Vec<Effect>>,
    effect_type: &'static StatusEffect,
) -> Option<CountDown> {
    let effect = effects.get_mut(&effect_type)?;
    tick_down_duration(effect);
    if let Some(hidden) = hidden_effects.get_mut(&effect_type) {
        hidden.iter_mut().for_each(tick_down_duration);
        if effect.duration == 0
            && let Some(next) = hidden.first()
        {
            return Some(CountDown::Takeover {
                current: effect.clone(),
                next: next.clone(),
            });
        }
        if hidden.is_empty() {
            hidden_effects.remove(&effect_type);
        }
    }
    Some(counted_down(effect))
}

/// Whether a counted-down effect ran out or is due for its periodic resend.
fn counted_down(effect: &Effect) -> CountDown {
    let expired = !has_remaining_duration(effect);
    CountDown::Done {
        resend: (!expired && effect.duration % EFFECT_RESEND_INTERVAL == 0).then(|| effect.clone()),
        expired,
    }
}

/// Levitation's upward speed per level.
pub const LEVITATION_SPEED_PER_LEVEL: f64 = 0.05;
/// Jump boost's extra jump power per level.
const JUMP_BOOST_PER_LEVEL: f32 = 0.1;
/// Resistance reduces damage in steps of 1/25, 5 steps per level.
pub(crate) const RESISTANCE_STEPS: i32 = 25;
pub(crate) const RESISTANCE_STEPS_PER_LEVEL: i32 = 5;

impl LivingEntity {
    #[must_use]
    pub fn get_jump_boost_power(&self) -> f32 {
        self.get_effect(&StatusEffect::JUMP_BOOST)
            .map_or(0.0, |effect| {
                strength::per_level(JUMP_BOOST_PER_LEVEL, effect.amplifier)
            })
    }

    /// Removes every effect; plugins can keep single ones.
    pub fn remove_all_effects(&self, cause: EffectCause) -> bool {
        let effects: Vec<_> = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .copied()
            .collect();

        let mut succeeded = false;
        for effect in effects {
            if self.remove_effect_as(effect, EffectAction::Cleared, cause) {
                succeeded = true;
            }
        }

        succeeded
    }

    /// Asks plugins about an effect change: `None` when cancelled, else the duration and
    /// amplifier to use.
    fn effect_event(
        &self,
        effect: &Effect,
        old: Option<&Effect>,
        action: EffectAction,
        cause: EffectCause,
    ) -> Option<(i32, u8)> {
        let Some(event) = self.entity.world.load().plugin_event(|| {
            EntityPotionEffectEvent::new(
                self.entity.entity_id,
                effect.effect_type.translation_key.to_string(),
                effect.duration,
                effect.amplifier,
                action,
                cause,
                old.map(|old| old.duration),
                old.map(|old| old.amplifier),
            )
        }) else {
            return Some((effect.duration, effect.amplifier));
        };
        (!event.cancelled).then_some((event.duration, event.amplifier))
    }

    /// The event for giving the entity `effect`: `Changed` when it has the effect, else
    /// `Added`. `None` when cancelled, else the duration and amplifier to use.
    fn add_event(&self, effect: &Effect, cause: EffectCause) -> Option<(i32, u8)> {
        let old = self.get_effect(effect.effect_type);
        let action = if old.is_some() {
            EffectAction::Changed
        } else {
            EffectAction::Added
        };
        self.effect_event(effect, old.as_ref(), action, cause)
    }

    /// Undead: healing hurts them, harming heals them.
    #[must_use]
    pub fn is_inverted_heal_and_harm(&self) -> bool {
        self.entity
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_INVERTED_HEALING_AND_HARM)
    }

    /// Vanilla `applyInstantaneousEffect` at `scale`. False for effects that are not instantaneous.
    ///
    /// Saturation fires the add event with `cause`, as it did when it was added as an effect.
    pub fn apply_instant_effect(
        &self,
        effect_type: &'static StatusEffect,
        amplifier: u8,
        scale: f64,
        source: Option<EffectSource<'_>>,
        cause: EffectCause,
    ) -> bool {
        if !effect_type.instantaneous {
            return false;
        }
        let amplifier = if effect_type == &StatusEffect::INSTANT_HEALTH
            || effect_type == &StatusEffect::INSTANT_DAMAGE
        {
            amplifier
        } else {
            let Some((_, amplifier)) =
                self.add_event(&Effect::new(effect_type, 1, amplifier), cause)
            else {
                return true;
            };
            amplifier
        };
        if let Some(mob_effect) = get_mob_effect(effect_type) {
            mob_effect.apply_instantaneous_effect(self, amplifier, scale, source);
        }
        true
    }

    /// Vanilla `triggerOnDeathMobEffects` on removal after death. The effects stay: a removed
    /// mob is gone, and a respawning player drops them before `PlayerRespawnEvent`.
    pub(crate) fn trigger_on_death_mob_effects(&self) {
        let effects: Vec<_> = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(|effect| (effect.effect_type, effect.amplifier))
            .collect();
        for (effect_type, amplifier) in effects {
            if let Some(mob_effect) = get_mob_effect(effect_type) {
                mob_effect.on_mob_removed(self, amplifier);
            }
        }
    }

    /// Vanilla `canBeAffected`: the entity type's immunity tags.
    pub(crate) fn can_be_affected(&self, effect: &Effect) -> bool {
        let entity_type = self.entity.entity_type;
        let immunities = [
            (
                &StatusEffect::INFESTED,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_INFESTED,
            ),
            (
                &StatusEffect::FREEZING,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_FREEZING,
            ),
            (
                &StatusEffect::OOZING,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_OOZING,
            ),
            (
                &StatusEffect::REGENERATION,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_REGENERATION,
            ),
            (
                &StatusEffect::POISON,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_POISON,
            ),
            (
                &StatusEffect::WITHER,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_WITHER,
            ),
            (
                &StatusEffect::WEAKNESS,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_WEAKNESS,
            ),
        ];
        !immunities
            .iter()
            .any(|(status, tag)| effect.effect_type == *status && entity_type.has_tag(tag))
    }

    pub fn add_effect(&self, effect: Effect, cause: EffectCause) -> bool {
        self.add_effect_with_source(effect, None, cause)
    }

    pub fn add_effect_with_source(
        &self,
        effect: Effect,
        source: Option<&dyn EntityBase>,
        cause: EffectCause,
    ) -> bool {
        self.approve_effect_add(effect, cause)
            .is_some_and(|(effect, modifiers)| self.add_approved_effect(effect, &modifiers, source))
    }

    /// Turns `from` into `into` as one change, like bad omen into a raid or trial omen:
    /// plugins are asked about both halves before either happens, so a veto on one leaves
    /// `from` as it is. `false` when cancelled, or when the entity does not have `from` or a
    /// plugin changed it while being asked.
    pub fn convert_effect(
        &self,
        from: &'static StatusEffect,
        into: Effect,
        cause: EffectCause,
    ) -> bool {
        let Some(source) = self.get_effect(from) else {
            return false;
        };
        let Some((into, into_modifiers)) = self.approve_effect_add(into, cause) else {
            return false;
        };
        let Some(approvals) = self.approve_effect_removal(from, EffectAction::Removed, cause)
        else {
            return false;
        };
        // Approved as it was before either question: a change during either keeps it.
        if !same_effect(&approvals.0, &source) || !self.remove_approved_effect(from, &approvals) {
            return false;
        }
        self.add_approved_effect(into, &into_modifiers, None);
        true
    }

    /// Asks plugins about adding `effect` and the modifiers it brings, without adding it yet:
    /// `None` when the entity cannot have it or a plugin cancels, else the effect with the
    /// approved duration and amplifier, for [`Self::add_approved_effect`].
    fn approve_effect_add(
        &self,
        mut effect: Effect,
        cause: EffectCause,
    ) -> Option<(Effect, EffectModifiers)> {
        let refuses_effects = self
            .entity
            .behavior
            .as_ref()
            .is_some_and(|behavior| !behavior.accepts_effects());
        if refuses_effects || !self.can_be_affected(&effect) {
            return None;
        }
        let (duration, amplifier) = self.add_event(&effect, cause)?;
        effect.duration = duration;
        effect.amplifier = amplifier;
        // Only a stronger or equal effect becomes the active one; a weaker one is queued and
        // leaves the modifiers as they are.
        let becomes_active = self
            .get_effect(effect.effect_type)
            .is_none_or(|current| amplifier >= current.amplifier);
        let modifiers = if becomes_active {
            self.approve_effect_modifiers(effect.effect_type, amplifier)?
        } else {
            Vec::new()
        };
        Some((effect, modifiers))
    }

    /// Asks plugins about `effect_type`'s attribute modifiers at `amplifier`: `None` when one
    /// is cancelled. Attributes the entity's type lacks are skipped.
    fn approve_effect_modifiers(
        &self,
        effect_type: &'static StatusEffect,
        amplifier: u8,
    ) -> Option<EffectModifiers> {
        effect_type
            .attribute_modifiers
            .iter()
            .filter(|m| self.has_attribute(m.attribute))
            .map(|m| {
                let modifier = Modifier {
                    id: m.id.into(),
                    amount: strength::per_level(m.base_value, amplifier),
                    operation: m.operation,
                };
                self.approve_modifier_add(m.attribute, modifier, AttributeCause::Effect)
                    .map(|modifier| (m.attribute, modifier))
            })
            .collect()
    }

    /// Adds an effect [`Self::approve_effect_add`] approved, without asking again.
    fn add_approved_effect(
        &self,
        effect: Effect,
        modifiers: &[(&'static Attributes, Modifier)],
        source: Option<&dyn EntityBase>,
    ) -> bool {
        let effect_type = effect.effect_type;
        let amplifier = effect.amplifier;
        let merged = self.merge_effect(effect);

        if merged.changed {
            // Before the packet, whose listeners may remove the effect and clear the flag.
            if effect_type == &StatusEffect::INVISIBILITY {
                self.entity.set_invisible(true);
            }
            if effect_type == &StatusEffect::GLOWING {
                self.entity.set_glowing_from_effect(true);
            }
            // The approved modifiers belong to this amplifier; at another one, the active
            // effect's modifiers stay as they are.
            let modifiers = if merged.active.amplifier == amplifier {
                modifiers
            } else {
                &[]
            };
            // The client only blends in a newly added effect.
            self.refresh_effect(&merged.active, merged.added, modifiers);
        }

        // After the new max absorption is in place.
        if let Some(mob_effect) = get_mob_effect(effect_type) {
            mob_effect.on_effect_started(self, amplifier);
        }

        if !merged.changed {
            return false;
        }

        // The effect's own sound, on a new effect only.
        if merged.added
            && !self.entity.is_silent()
            && let Some(sound) = effect_type.apply_sound
        {
            let category = self.entity.entity_type.sound_source;
            self.entity.world.load().play_sound_fine(
                sound,
                category,
                &self.entity.pos.load(),
                1.0,
                1.0,
            );
        }
        self.trigger_effects_changed(source);
        self.sync_effect_particles();

        true
    }

    /// The active effects for a Bedrock pairing, each with its current generation.
    pub(crate) fn bedrock_pairing_effects(&self) -> Vec<(Effect, u32)> {
        let Ok(active) = self.active_effects.try_lock() else {
            return Vec::new();
        };
        active
            .values()
            .map(|effect| {
                (
                    effect.clone(),
                    self.pairing_generations.get(effect.effect_type),
                )
            })
            .collect()
    }

    fn invalidate_pairing_effect(&self, effect_type: &StatusEffect) {
        self.pairing_generations.bump(effect_type);
    }

    fn merge_effect(&self, effect: Effect) -> MergedEffect {
        let mut effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(current) = effects.get_mut(&effect.effect_type) else {
            effects.insert(effect.effect_type, effect.clone());
            self.forget_expiration_veto(effect.effect_type);
            return MergedEffect {
                active: effect,
                changed: true,
                added: true,
            };
        };
        let mut hidden_effects = self
            .hidden_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // TODO: avoid this allocation on every merge. Let `update_effect` work on the active
        // effect and the queue in place (or on the queue's own `Vec` with the active effect
        // pushed in front) instead of building a new `Vec` and splitting it apart again.
        let mut chain = vec![current.clone()];
        chain.extend(
            hidden_effects
                .remove(&effect.effect_type)
                .unwrap_or_default(),
        );
        let changed = update_effect(&mut chain, 0, &effect);
        if changed {
            self.invalidate_pairing_effect(effect.effect_type);
            self.forget_expiration_veto(effect.effect_type);
        }
        let mut chain = chain.into_iter();
        if let Some(updated) = chain.next() {
            *current = updated;
        }
        let hidden: Vec<_> = chain.collect();
        if !hidden.is_empty() {
            hidden_effects.insert(effect.effect_type, hidden);
        }
        MergedEffect {
            active: current.clone(),
            changed,
            added: false,
        }
    }

    /// Vanilla `onEffectAdded`, or `onEffectUpdated` with its attribute refresh.
    /// `modifiers` were approved before the effect changed.
    fn refresh_effect(
        &self,
        effect: &Effect,
        added: bool,
        modifiers: &[(&'static Attributes, Modifier)],
    ) {
        for (attribute, modifier) in modifiers {
            self.add_approved_modifier(attribute, modifier.clone(), true);
        }
        if !added && !effect.effect_type.attribute_modifiers.is_empty() {
            self.refresh_dirty_attributes_now();
        }
        self.send_effect_update(effect, added);
    }

    /// Vanilla `refreshDirtyAttributes` outside the tick: clamps health and absorption at once.
    fn refresh_dirty_attributes_now(&self) {
        if let Some(caller) = self
            .entity
            .world
            .load()
            .get_entity_by_id(self.entity.entity_id)
        {
            self.refresh_dirty_attributes(caller.as_ref());
        }
    }

    /// `added` marks a newly added effect, which the entity's own client blends in.
    fn send_effect_update(&self, effect: &Effect, added: bool) {
        let bedrock_event = if added {
            CMobEffect::EVENT_ADD
        } else {
            CMobEffect::EVENT_MODIFY
        };
        let id = self.entity.entity_id;
        let (je_packet, be_packet) = effect_update_packets(id, effect, added, bedrock_event);
        // Vanilla `sendEffectToPassengers` never blends.
        let passenger_packet =
            added.then(|| effect_update_packets(id, effect, false, bedrock_event).0);
        self.send_effect_packets(
            &je_packet,
            passenger_packet.as_ref().unwrap_or(&je_packet),
            be_packet.as_ref(),
        );
    }

    /// Sends an effect change to the entity's own player and its Java passengers, as vanilla
    /// does, and to Bedrock viewers, which show other entities' effects too. Bedrock passengers
    /// view the entity, so they get it once, with the viewers.
    fn send_effect_packets<J: ClientPacket + Sync>(
        &self,
        je_packet: &J,
        passenger_packet: &J,
        be_packet: Option<&CMobEffect>,
    ) {
        let world = self.entity.world.load();
        if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            match be_packet {
                Some(be_packet) => player.try_enqueue_packet_editioned(je_packet, be_packet),
                None => player.try_send_client_packet(je_packet),
            }
        }
        for passenger in self
            .entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            if let Some(player) = passenger.get_player()
                && player.client.bedrock().is_none()
            {
                player.try_send_client_packet(passenger_packet);
            }
        }
        if let Some(be_packet) = be_packet {
            world.send_to_tracking_players_bedrock(&self.entity, be_packet);
        }
    }

    /// Vanilla `PlayerList.sendActiveEffects`: every effect of this entity, to `player`.
    pub fn send_active_effects_to(&self, player: &Player) {
        // Copied out, so nothing that runs while sending waits on the lock.
        let effects: Vec<Effect> = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for effect in &effects {
            let (je_packet, be_packet) =
                effect_update_packets(self.entity.entity_id, effect, false, CMobEffect::EVENT_ADD);
            match &be_packet {
                Some(be_packet) => player.try_enqueue_packet_editioned(&je_packet, be_packet),
                None => player.try_send_client_packet(&je_packet),
            }
        }
    }

    fn trigger_effects_changed(&self, source: Option<&dyn EntityBase>) {
        let world = self.entity.world.load();
        if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            player.trigger_effects_changed(source);
        }
    }

    fn sync_effect_particles(&self) {
        let effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_effects = !effects.is_empty();
        let particles = EffectParticles(
            effects
                .values()
                .filter(|effect| effect.show_particles)
                .map(EffectParticle::from_effect)
                .collect(),
        );
        let ambient = effects
            .values()
            .filter(|effect| effect.show_particles)
            .all(|effect| effect.ambient);
        drop(effects);

        self.entity
            .set_synced_data(tracked_data::living_entity::EFFECT_PARTICLES, particles);
        if has_effects {
            self.entity
                .set_synced_data(tracked_data::living_entity::EFFECT_AMBIENCE_ID, ambient);
        }
    }

    pub fn remove_effect(&self, effect_type: &'static StatusEffect, cause: EffectCause) -> bool {
        self.remove_effect_as(effect_type, EffectAction::Removed, cause)
    }

    fn remove_effect_as(
        &self,
        effect_type: &'static StatusEffect,
        action: EffectAction,
        cause: EffectCause,
    ) -> bool {
        self.approve_effect_removal(effect_type, action, cause)
            .is_some_and(|approvals| self.remove_approved_effect(effect_type, &approvals))
    }

    /// Asks plugins about removing `effect_type`, and its attribute modifiers, without
    /// removing it yet: `None` when the entity does not have it or a plugin cancels, else the
    /// effect as it was approved and the approval for each of its modifiers.
    fn approve_effect_removal(
        &self,
        effect_type: &'static StatusEffect,
        action: EffectAction,
        cause: EffectCause,
    ) -> Option<ApprovedEffectRemoval> {
        // Removing an absent effect changes nothing.
        let current = self.get_effect(effect_type)?;
        self.effect_event(&current, Some(&current), action, cause)?;
        // Its modifiers go with it, so every veto is resolved first: a vetoed modifier keeps
        // the effect too, rather than outliving it.
        let modifiers = effect_type
            .attribute_modifiers
            .iter()
            .map(|modifier| {
                self.approve_modifier_removal(
                    modifier.attribute,
                    modifier.id,
                    AttributeCause::Effect,
                )
            })
            .collect::<Option<_>>()?;
        Some((current, modifiers))
    }

    /// Removes an effect [`Self::approve_effect_removal`] approved, without asking again.
    /// `false` when it went away or was replaced meanwhile: the replacement stays.
    fn remove_approved_effect(
        &self,
        effect_type: &'static StatusEffect,
        (approved, approvals): &ApprovedEffectRemoval,
    ) -> bool {
        let succeeded = {
            let mut active = self
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !active
                .get(&effect_type)
                .is_some_and(|current| same_effect(current, approved))
            {
                return false;
            }
            let mut hidden = self
                .hidden_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hidden.remove(&effect_type);
            self.invalidate_pairing_effect(effect_type);
            active.remove(&effect_type).is_some()
        };
        // A plugin handler removed it meanwhile.
        if !succeeded {
            return false;
        }
        self.forget_expiration_veto(effect_type);

        for (m, approval) in effect_type.attribute_modifiers.iter().zip(approvals) {
            self.remove_approved_modifier(m.attribute, m.id, approval);
        }
        if !effect_type.attribute_modifiers.is_empty() {
            self.refresh_dirty_attributes_now();
        }

        if effect_type == &StatusEffect::INVISIBILITY {
            self.entity.set_invisible(false);
        }
        if effect_type == &StatusEffect::GLOWING {
            self.entity.set_glowing_from_effect(false);
        }

        // Sent after the cleanup (vanilla `ServerPlayer.onEffectsRemoved`), and not at all once
        // something re-added the effect meanwhile: its own update is newer.
        if !self.has_effect(effect_type) {
            let je_packet = CRemoveMobEffect::new(
                self.entity.entity_id.into(),
                VarInt(i32::from(effect_type.id)),
            );
            let be_packet = bedrock_remove_effect_packet(self.entity.entity_id, effect_type);
            self.send_effect_packets(&je_packet, &je_packet, be_packet.as_ref());
        }

        self.sync_effect_particles();
        self.trigger_effects_changed(None);
        true
    }

    pub fn has_effect(&self, effect: &'static StatusEffect) -> bool {
        self.active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&effect)
    }

    /// The effect's level, amplifier 0 being level 1, or 0 without the effect.
    pub fn effect_level(&self, effect: &'static StatusEffect) -> i32 {
        self.active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&effect)
            .map_or(0, |effect| strength::level(effect.amplifier))
    }

    pub fn get_effect(&self, effect: &'static StatusEffect) -> Option<Effect> {
        self.active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&effect)
            .cloned()
    }

    pub(crate) fn tick_effects(&self) {
        // One slot per effect type, on the stack: this runs every tick.
        let effect_types = {
            let Ok(effects) = self.active_effects.try_lock() else {
                return;
            };
            if effects.is_empty() {
                return;
            }
            StackList::<&'static StatusEffect, EFFECT_COUNT>::collect(
                StatusEffect::ALL[0],
                effects.keys().copied(),
            )
        };

        let entity_age = self.entity.tick_count.load(Relaxed);
        let mut effects_changed = false;

        for &effect_type in effect_types.iter() {
            // One lock in the common case: no tick behaviour due, so it counts down right here.
            let step = {
                let mut effects = self
                    .active_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(effect) = effects.get(&effect_type) else {
                    continue;
                };
                if !has_remaining_duration(effect) {
                    // Kept by an expiration veto: a weaker effect queued since takes over.
                    let next = self
                        .hidden_effects
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&effect_type)
                        .and_then(|hidden| hidden.first().cloned());
                    next.map_or(TickStep::Expired, |next| {
                        TickStep::Counted(CountDown::Takeover {
                            current: effect.clone(),
                            next,
                        })
                    })
                } else if let Some(mob_effect) = get_mob_effect(effect_type).filter(|mob_effect| {
                    let tick_duration = if effect.duration == INFINITE_DURATION {
                        entity_age
                    } else {
                        effect.duration
                    };
                    mob_effect.should_apply_effect_tick(tick_duration, effect.amplifier)
                }) {
                    TickStep::Apply(mob_effect, effect.amplifier)
                } else {
                    let mut hidden_effects = self
                        .hidden_effects
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let Some(count_down) =
                        count_down_locked(&mut effects, &mut hidden_effects, effect_type)
                    else {
                        continue;
                    };
                    TickStep::Counted(count_down)
                }
            };

            let count_down = match step {
                TickStep::Expired => {
                    self.expire_effect(effect_type);
                    continue;
                }
                // The behaviour runs unlocked: it may add or remove effects.
                TickStep::Apply(mob_effect, amplifier) => {
                    if !mob_effect.apply_effect_tick(self, amplifier) {
                        self.expire_effect(effect_type);
                        continue;
                    }
                    let counted = {
                        let mut effects = self
                            .active_effects
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let mut hidden_effects = self
                            .hidden_effects
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        count_down_locked(&mut effects, &mut hidden_effects, effect_type)
                    };
                    let Some(count_down) = counted else {
                        continue;
                    };
                    count_down
                }
                TickStep::Counted(count_down) => count_down,
            };
            effects_changed |= self.finish_count_down(effect_type, count_down);
        }

        if effects_changed {
            self.trigger_effects_changed(None);
        }
    }

    /// Sends and removes what counting an effect down asked for, letting a queued weaker
    /// effect take over once a plugin allows it. `true` when clients were sent an update.
    fn finish_count_down(&self, effect_type: &'static StatusEffect, count_down: CountDown) -> bool {
        let (downgraded, resend, expired) = match count_down {
            CountDown::Done { resend, expired } => (false, resend, expired),
            CountDown::Takeover {
                mut current,
                mut next,
            } => {
                // Asked outside the locks; a cancelled takeover drops the queue and lets it
                // expire. A queue changed meanwhile asks again about its new head, a few times
                // at most before it counts as cancelled.
                let mut attempts = TAKEOVER_ATTEMPTS;
                // A vetoed modifier of the weaker effect counts as a cancelled takeover.
                let (taken, modifiers) = loop {
                    attempts -= 1;
                    let approved = self
                        .effect_event(
                            &next,
                            Some(&current),
                            EffectAction::Changed,
                            EffectCause::Expiration,
                        )
                        .and_then(|approved| {
                            Some((
                                approved,
                                self.approve_effect_modifiers(effect_type, approved.1)?,
                            ))
                        });
                    let decision = approved.as_ref().map(|&(approved, _)| approved);
                    match self.take_over(effect_type, &next, decision, attempts == 0) {
                        TakeOver::Done(taken) => {
                            break (taken, approved.map(|(_, modifiers)| modifiers));
                        }
                        TakeOver::HeadChanged {
                            current: now,
                            next: head,
                        } => {
                            current = now;
                            next = head;
                        }
                    }
                };
                let Some((downgraded, resend, expired)) = taken else {
                    return false;
                };
                if let Some(effect) = &downgraded {
                    self.refresh_effect(effect, false, modifiers.as_deref().unwrap_or_default());
                    self.sync_effect_particles();
                }
                (downgraded.is_some(), resend, expired)
            }
        };
        let changed = downgraded || resend.is_some();
        if let Some(effect) = &resend {
            self.send_effect_update(effect, false);
        }
        if expired {
            self.expire_effect(effect_type);
        }
        changed
    }

    /// Removes an effect that ran out. A plugin that cancels this keeps it, and is not asked
    /// again until the effect changes.
    fn expire_effect(&self, effect_type: &'static StatusEffect) {
        if self.expiration_vetoes().contains(&effect_type) {
            return;
        }
        let Some(asked) = self.get_effect(effect_type) else {
            return;
        };
        if self.remove_effect(effect_type, EffectCause::Expiration) {
            return;
        }
        // A listener that refreshed the effect meanwhile did not veto the new one.
        let effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if effects
            .get(&effect_type)
            .is_some_and(|current| same_effect(current, &asked))
        {
            self.expiration_vetoes().insert(effect_type);
        }
    }

    fn forget_expiration_veto(&self, effect_type: &'static StatusEffect) {
        self.expiration_vetoes().remove(&effect_type);
    }

    fn expiration_vetoes(&self) -> std::sync::MutexGuard<'_, FxHashSet<&'static StatusEffect>> {
        self.expiration_vetoes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Replaces a run-out effect with the queue's head when plugins `approved` `candidate`,
    /// else drops the queue. Either answer is about `candidate` only: when the head is no
    /// longer it, `HeadChanged` asks about the new head, unless `last_attempt`, which drops
    /// the queue. `Done(None)` when the effect went away meanwhile.
    fn take_over(
        &self,
        effect_type: &'static StatusEffect,
        candidate: &Effect,
        approved: Option<(i32, u8)>,
        last_attempt: bool,
    ) -> TakeOver {
        let mut effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut hidden_effects = self
            .hidden_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(effect) = effects.get_mut(&effect_type) else {
            return TakeOver::Done(None);
        };
        let mut downgraded = None;
        if effect.duration == 0
            && let Some(hidden) = hidden_effects.get_mut(&effect_type)
        {
            let head_changed = hidden
                .first()
                .is_some_and(|head| !same_effect(candidate, head));
            if head_changed
                && !last_attempt
                && let Some(head) = hidden.first()
            {
                return TakeOver::HeadChanged {
                    current: effect.clone(),
                    next: head.clone(),
                };
            }
            if let Some((duration, amplifier)) = approved
                && !head_changed
                && !hidden.is_empty()
            {
                self.invalidate_pairing_effect(effect_type);
                self.forget_expiration_veto(effect_type);
                *effect = Effect {
                    duration,
                    amplifier,
                    ..hidden.remove(0)
                };
                downgraded = Some(effect.clone());
            } else {
                hidden.clear();
            }
            if hidden.is_empty() {
                hidden_effects.remove(&effect_type);
            }
        }
        let CountDown::Done { resend, expired } = counted_down(effect) else {
            return TakeOver::Done(None);
        };
        TakeOver::Done(Some((downgraded, resend, expired)))
    }

    pub(crate) fn read_effects_nbt(&self, nbt: &NbtCompound) {
        let mut read_effects = Vec::new();
        for effect in nbt.get_list("active_effects").unwrap_or_default() {
            if let NbtTag::Compound(effect_nbt) = effect
                && let Some(effect) = Effect::create_from_nbt(&mut effect_nbt.clone())
            {
                let hidden = read_hidden_effects(effect.effect_type, effect_nbt);
                read_effects.push((effect, hidden));
            }
        }
        let mut active_effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut hidden_effects = self
            .hidden_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.pairing_generations.bump_all();
        self.expiration_vetoes().clear();
        active_effects.clear();
        hidden_effects.clear();
        for (effect, hidden) in read_effects {
            if !hidden.is_empty() {
                hidden_effects.insert(effect.effect_type, hidden);
            }
            active_effects.insert(effect.effect_type, effect);
        }
        drop(hidden_effects);
        self.entity
            .set_glowing_from_effect(active_effects.contains_key(&StatusEffect::GLOWING));
        self.entity
            .set_invisible(active_effects.contains_key(&StatusEffect::INVISIBILITY));
        drop(active_effects);
        self.sync_effect_particles();
    }

    pub(crate) fn write_effects_nbt(&self, nbt: &mut NbtCompound) {
        let effects_vec: Vec<(Effect, Vec<Effect>)> = {
            let effects = self
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let hidden_effects = self
                .hidden_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            effects
                .values()
                .map(|effect| {
                    let hidden = hidden_effects
                        .get(&effect.effect_type)
                        .cloned()
                        .unwrap_or_default();
                    (effect.clone(), hidden)
                })
                .collect()
        };
        if !effects_vec.is_empty() {
            let mut effects_list = Vec::with_capacity(effects_vec.len());
            for (effect, hidden) in effects_vec {
                let mut effect_nbt = NbtCompound::new();
                effect.write_nbt(&mut effect_nbt);
                write_hidden_effects(&mut effect_nbt, &hidden);
                effects_list.push(NbtTag::Compound(effect_nbt));
            }
            nbt.put("active_effects", NbtTag::List(effects_list));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_protocol::java::client::play::Metadata;

    use super::*;
    use crate::entity::ai::test_support::{self, world};
    use crate::plugin::api::events::EventPriority;
    use crate::plugin::api::events::entity::EffectItemCause;
    use crate::plugin::api::events::entity::EntityAttributeChangeEvent;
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
    async fn plugins_can_cancel_and_change_effect_actions() -> TestResult {
        let speed = |amplifier| Effect::new(&StatusEffect::SPEED, 200, amplifier);
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        server.plugin_manager.register_blocking(
            Arc::new(Listener(|event: &mut EntityPotionEffectEvent| {
                match (event.action, event.cause) {
                    (EffectAction::Added, EffectCause::Command)
                    | (
                        EffectAction::Removed | EffectAction::Cleared,
                        EffectCause::Item(EffectItemCause::Milk),
                    ) => {
                        event.cancelled = true;
                    }
                    (EffectAction::Added, EffectCause::Item(EffectItemCause::Food)) => {
                        event.amplifier = 3;
                    }
                    _ => {}
                }
            })),
            EventPriority::Normal,
            None,
        );
        // A vetoed modifier keeps its effect out too.
        server.plugin_manager.register_blocking(
            Arc::new(Listener(|event: &mut EntityAttributeChangeEvent| {
                if event.modifier_id.as_deref() == Some("minecraft:effect.slowness") {
                    event.cancelled = true;
                }
            })),
            EventPriority::Normal,
            None,
        );
        let living = test_support::living(&world, &EntityType::PIG);

        let slowness = Effect::new(&StatusEffect::SLOWNESS, 200, 0);
        assert!(!living.add_effect(slowness, EffectCause::Plugin));
        assert!(!living.has_effect(&StatusEffect::SLOWNESS));
        assert!(
            living
                .get_attribute_modifier(&Attributes::MOVEMENT_SPEED, "minecraft:effect.slowness")
                .is_none()
        );

        assert!(!living.add_effect(speed(0), EffectCause::Command));
        assert!(!living.has_effect(&StatusEffect::SPEED));

        assert!(living.add_effect(speed(0), EffectCause::Item(EffectItemCause::Food)));
        let amplifier = living
            .get_effect(&StatusEffect::SPEED)
            .map(|effect| effect.amplifier);
        assert_eq!(amplifier, Some(3));

        assert!(!living.remove_effect(
            &StatusEffect::SPEED,
            EffectCause::Item(EffectItemCause::Milk)
        ));
        assert!(!living.remove_all_effects(EffectCause::Item(EffectItemCause::Milk)));
        assert!(living.has_effect(&StatusEffect::SPEED));

        assert!(living.remove_effect(&StatusEffect::SPEED, EffectCause::Command));
        assert!(!living.has_effect(&StatusEffect::SPEED));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn weaker_longer_effect_takes_over_when_the_stronger_one_runs_out() -> TestResult {
        let regeneration =
            |duration, amplifier| Effect::new(&StatusEffect::REGENERATION, duration, amplifier);
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = test_support::living(&world, &EntityType::PIG);

        assert!(living.add_effect(regeneration(200, 1), EffectCause::Unknown));
        // The weaker effect only queues behind the active one, so nothing visibly changes.
        assert!(!living.add_effect(regeneration(300, 0), EffectCause::Unknown));
        let active = living.get_effect(&StatusEffect::REGENERATION);
        assert_eq!(
            active.map(|effect| (effect.amplifier, effect.duration)),
            Some((1, 200))
        );

        let mut nbt = NbtCompound::new();
        living.write_living_nbt(&mut nbt);
        let restored = test_support::living(&world, &EntityType::PIG);
        restored.read_living_nbt_non_mut(&nbt);

        let mut states = Vec::new();
        for entity in [&living, &restored] {
            for _ in 0..200 {
                entity.tick_effects();
            }
            states.push(
                entity
                    .get_effect(&StatusEffect::REGENERATION)
                    .map(|effect| (effect.amplifier, effect.duration)),
            );
        }
        for _ in 0..100 {
            living.tick_effects();
        }
        let expired = !living.has_effect(&StatusEffect::REGENERATION);
        world.level.shutdown().await;

        assert_eq!(states, [Some((0, 100)), Some((0, 100))]);
        assert!(expired);
        Ok(())
    }

    #[tokio::test]
    async fn absorption_fills_up_to_its_own_new_max() -> TestResult {
        let absorption = |amplifier| Effect::new(&StatusEffect::ABSORPTION, 2400, amplifier);
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = test_support::living(&world, &EntityType::PIG);

        living.add_effect(absorption(0), EffectCause::Unknown);
        let first = living.get_absorption();
        living.add_effect(absorption(3), EffectCause::Unknown);
        let upgraded = living.get_absorption();
        living.absorption.store(2.0);
        living.add_effect(absorption(0), EffectCause::Unknown);
        let topped_up = living.get_absorption();
        world.level.shutdown().await;

        assert_eq!((first, upgraded, topped_up), (4.0, 16.0, 4.0));
        Ok(())
    }

    #[tokio::test]
    async fn instant_health_effect_heals_once_and_ends_on_its_own_tick() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = test_support::living(&world, &EntityType::PIG);
        living.health.store(5.0);

        living.add_effect(
            Effect::new(&StatusEffect::INSTANT_HEALTH, 1, 0),
            EffectCause::Unknown,
        );
        let before_tick = (
            living.health.load(),
            living.has_effect(&StatusEffect::INSTANT_HEALTH),
        );
        living.tick_effects();
        let after_tick = (
            living.health.load(),
            living.has_effect(&StatusEffect::INSTANT_HEALTH),
        );

        world.level.shutdown().await;

        assert_eq!(before_tick, (5.0, true));
        assert_eq!(after_tick, (9.0, false));
        Ok(())
    }

    #[test]
    fn regeneration_particle_metadata_uses_vanilla_argb_color() {
        let effect = Effect::new(&StatusEffect::REGENERATION, 200, 0);
        let metadata = Metadata::new(
            tracked_data::living_entity::EFFECT_PARTICLES,
            EffectParticles(vec![EffectParticle::from_effect(&effect)]),
        );
        let mut bytes = Vec::new();

        metadata
            .write(&mut bytes, &JavaMinecraftVersion::V_26_4)
            .unwrap();

        assert_eq!(bytes, [10, 17, 1, 28, 0xff, 0xcd, 0x5c, 0xab]);
    }
}
