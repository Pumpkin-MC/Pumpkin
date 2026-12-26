use crate::entity::EntityBase;
use crate::entity::mob::Mob;
use crate::item::items::crossbow::CrossbowItem;

pub trait CrossbowAttackMob: Send + Sync {
    fn set_charging_crossbow(&self, is_charging: bool);
    fn is_charging_crossbow(&self) -> bool;
    fn on_crossbow_attack_performed(&self) {}

    fn perform_ranged_attack(&self, mob: &dyn Mob, target: &dyn EntityBase, _distance_factor: f32) {
        CrossbowItem::perform_mob_crossbow_attack(mob, target, CrossbowItem::MOB_ARROW_POWER);
    }
}
