use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::tag::{self, Taggable};

use crate::entity::combat::CombatRules;
use crate::entity::living::{LivingEntity, source_weapon_item};
use crate::entity::{EntityBase, GearDamage};

impl LivingEntity {
    /// Calculates damage after armor reduction, mirroring vanilla `LivingEntity.getDamageAfterArmorAbsorb`.
    pub fn get_damage_after_armor_absorb(
        &self,
        caller: &dyn EntityBase,
        damage: f32,
        damage_type: &DamageType,
        source: Option<&dyn EntityBase>,
    ) -> f32 {
        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_ARMOR) {
            return damage;
        }

        self.do_hurt_equipment(
            *damage_type,
            damage,
            caller.hurt_gear_slots(GearDamage::Armor),
        );
        let armor = self.get_attribute_value(&Attributes::ARMOR).floor() as f32;
        let toughness = self.get_attribute_value(&Attributes::ARMOR_TOUGHNESS) as f32;

        let weapon = source_weapon_item(source);

        CombatRules::get_damage_after_absorb(damage, armor, toughness, weapon.as_ref())
    }
}
