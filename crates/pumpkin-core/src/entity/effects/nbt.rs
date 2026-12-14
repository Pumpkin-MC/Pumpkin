//! Saving and loading effects with the entity.

use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use tracing::warn;

use crate::entity::{NBTStorage, NBTStorageInit};

const MAX_HIDDEN_EFFECTS: usize = 255;

fn write_effect_details(effect: &Effect, nbt: &mut NbtCompound) {
    if effect.amplifier > 0 {
        nbt.put("amplifier", NbtTag::Byte(effect.amplifier as i8));
    }
    nbt.put("duration", NbtTag::Int(effect.duration));
    if effect.ambient {
        nbt.put("ambient", NbtTag::Byte(1));
    }
    if !effect.show_particles {
        nbt.put("show_particles", NbtTag::Byte(0));
    }
    nbt.put("show_icon", NbtTag::Byte(i8::from(effect.show_icon)));
}

fn read_effect_details(effect_type: &'static StatusEffect, nbt: &NbtCompound) -> Effect {
    let show_particles = nbt.get_byte("show_particles").unwrap_or(1) == 1;
    let amplifier = nbt
        .get_byte("amplifier")
        .map(|b| b as u8)
        .or_else(|| nbt.get_int("amplifier").map(|i| i.clamp(0, 255) as u8))
        .unwrap_or(0);
    Effect {
        effect_type,
        duration: nbt.get_int("duration").unwrap_or(0),
        amplifier,
        ambient: nbt.get_byte("ambient").unwrap_or(0) == 1,
        show_particles,
        show_icon: nbt
            .get_byte("show_icon")
            .map_or(show_particles, |show_icon| show_icon == 1),
        blend: false,
    }
}

pub(crate) fn write_hidden_effects(nbt: &mut NbtCompound, hidden: &[Effect]) {
    let mut nested: Option<NbtCompound> = None;
    for effect in hidden.iter().rev() {
        let mut current = NbtCompound::new();
        write_effect_details(effect, &mut current);
        if let Some(child) = nested {
            current.put("hidden_effect", NbtTag::Compound(child));
        }
        nested = Some(current);
    }
    if let Some(root_hidden) = nested {
        nbt.put("hidden_effect", NbtTag::Compound(root_hidden));
    }
}

#[must_use]
pub(crate) fn read_hidden_effects(
    effect_type: &'static StatusEffect,
    nbt: &NbtCompound,
) -> Vec<Effect> {
    let mut hidden = Vec::new();
    let mut current = nbt;
    while hidden.len() < MAX_HIDDEN_EFFECTS
        && let Some(hidden_nbt) = current.get_compound("hidden_effect")
    {
        hidden.push(read_effect_details(effect_type, hidden_nbt));
        current = hidden_nbt;
    }
    hidden
}

impl NBTStorage for Effect {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put("id", self.effect_type.minecraft_name);
        write_effect_details(self, nbt);
    }
}

impl NBTStorageInit for Effect {
    fn create_from_nbt(nbt: &mut NbtCompound) -> Option<Self> {
        let Some(effect_id) = nbt.get_string("id") else {
            warn!("Unable to read effect. Effect id is not present");
            return None;
        };
        let Some(effect_type) = StatusEffect::from_minecraft_name(effect_id) else {
            warn!("Unable to read effect. Unknown effect type: {effect_id}");
            return None;
        };
        Some(read_effect_details(effect_type, nbt))
    }
}
