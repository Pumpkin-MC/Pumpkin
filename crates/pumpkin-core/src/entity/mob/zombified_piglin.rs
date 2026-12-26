use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use pumpkin_data::BlockState;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use rand::RngExt;

use crate::entity::ai::goal::revenge::RevengeGoal;
use crate::entity::ai::goal::spear_use::SpearUseGoal;
use crate::entity::ai::goal::wander_around::WanderAroundGoal;
use crate::entity::ai::goal::zombie_attack::ZombieAttackGoal;
use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::ai::util::goal_utils;
use crate::entity::attributes::{Modifier, ModifierOperation};
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::{
    Entity, EntityBase,
    ai::behavior::neutral::apply_targets,
    mob::{
        Mob, MobEntity,
        equipment::RegionalDifficulty,
        neutral::{NeutralData, NeutralMob},
        spawn::{EntitySpawnReason, SpawnGroupData},
        zombie::ZombieEntityBase,
    },
};
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::plugin::api::events::entity::pig_zombie_anger::PigZombieAngerEvent;
use crate::world::World;

const SPEED_MODIFIER_ATTACKING_ID: &str = "minecraft:attacking";
const SPEED_MODIFIER_ATTACKING: f64 = 0.05;
const FIRST_ANGER_SOUND_DELAY: std::ops::RangeInclusive<i32> = 0..=20;
const ALERT_INTERVAL: std::ops::RangeInclusive<i32> = 80..=120;
const LAVA_MALUS: f32 = 8.0;
const GOLDEN_SPEAR_ODDS: i32 = 20;

pub struct ZombifiedPiglinEntity {
    entity: Arc<ZombieEntityBase>,
    neutral_data: NeutralData,
    play_first_anger_sound_in: AtomicI32,
    ticks_until_next_alert: AtomicI32,
}

impl ZombifiedPiglinEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = ZombieEntityBase::with_behaviour_goals(entity, add_behaviour_goals);
        entity
            .mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_pathfinding_malus(PathType::Lava, LAVA_MALUS);
        Arc::new(Self {
            entity,
            neutral_data: NeutralData::default(),
            play_first_anger_sound_in: AtomicI32::new(0),
            ticks_until_next_alert: AtomicI32::new(0),
        })
    }

    fn maybe_play_first_anger_sound(&self) {
        let remaining = self.play_first_anger_sound_in.load(Ordering::Relaxed);
        if remaining > 0 {
            self.play_first_anger_sound_in
                .store(remaining - 1, Ordering::Relaxed);
            if remaining == 1 {
                let pitch = self.get_mob_entity().living_entity.get_pitch() * 1.8;
                self.play_entity_sound(Sound::EntityZombifiedPiglinAngry, 2.0, pitch);
            }
        }
    }

    /// Hands the current target to nearby piglins that have none of their own.
    fn maybe_alert_others(&self, target: &Arc<dyn EntityBase>) {
        let remaining = self.ticks_until_next_alert.load(Ordering::Relaxed);
        if remaining > 0 {
            self.ticks_until_next_alert
                .store(remaining - 1, Ordering::Relaxed);
            return;
        }

        if self.has_line_of_sight(target.get_entity()) {
            for other in goal_utils::nearby_same_type(self) {
                let Some(other_mob) = other.get_mob() else {
                    continue;
                };
                if other_mob.get_mob_entity().get_target().is_some()
                    || other.is_allied_to(target.as_ref())
                {
                    continue;
                }
                other_mob.set_mob_target(Some(target.clone()), TargetReason::PigZombieTarget);
            }
        }

        self.ticks_until_next_alert
            .store(rand::random_range(ALERT_INTERVAL), Ordering::Relaxed);
    }

    fn update_attacking_speed(&self) {
        let living = &self.get_mob_entity().living_entity;
        let angry = self.is_angry();
        living.update_attribute(&Attributes::MOVEMENT_SPEED, |speed| {
            let has_modifier = speed
                .modifiers
                .iter()
                .any(|modifier| modifier.id == SPEED_MODIFIER_ATTACKING_ID);
            if angry && !self.entity.is_baby() && !has_modifier {
                speed.add_or_replace_modifier(Modifier {
                    id: SPEED_MODIFIER_ATTACKING_ID.to_string(),
                    amount: SPEED_MODIFIER_ATTACKING,
                    operation: ModifierOperation::Add,
                });
            } else if !angry && has_modifier {
                speed.remove_modifier(SPEED_MODIFIER_ATTACKING_ID);
            }
        });
    }
}

fn add_behaviour_goals(mob_entity: &MobEntity) {
    let goal_selector = &mob_entity.goals_selector;
    goal_selector.add_goal(1, Box::new(SpearUseGoal::new(1.0, 1.0, 10.0, 2.0)));
    goal_selector.add_goal(2, ZombieAttackGoal::new(1.0, false));
    goal_selector.add_goal(7, Box::new(WanderAroundGoal::water_avoiding(1.0)));
    let target_selector = &mob_entity.target_selector;
    target_selector.add_goal(1, Box::new(RevengeGoal::new(true).alerting_others()));
    apply_targets(target_selector, mob_entity, 2, 3, true);
}

impl NeutralMob for ZombifiedPiglinEntity {
    fn get_neutral_data(&self) -> &NeutralData {
        &self.neutral_data
    }

    fn approve_grudge(&self, target: &dyn EntityBase, ticks: i32) -> Option<i32> {
        let entity = self.get_entity();
        let Some(server) = entity.world.load().server.upgrade() else {
            return Some(ticks);
        };
        let mut event =
            PigZombieAngerEvent::new(entity.entity_id, Some(target.get_entity().entity_id), ticks);
        event = server.plugin_manager.fire_blocking(&server, event);
        (!event.cancelled).then_some(event.new_anger)
    }

    fn updates_anger_in_ai_step(&self) -> bool {
        true
    }
}

impl Mob for ZombifiedPiglinEntity {
    crate::zombie_mob_hooks!(entity);

    fn wants_to_pick_up(
        &self,
        stack: &ItemStack,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> bool {
        self.can_hold_item(stack)
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityZombieStep, 0.15, 1.0);
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(if self.is_angry() {
            Sound::EntityZombifiedPiglinAngry
        } else {
            Sound::EntityZombifiedPiglinAmbient
        })
    }

    fn as_neutral(&self) -> Option<&dyn NeutralMob> {
        Some(self)
    }

    fn is_preventing_player_rest(&self, player: &dyn EntityBase) -> bool {
        self.is_angry_at(player, &self.get_entity().world.load())
    }

    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        level.world().is_unobstructed(self.get_entity())
            && !level.contains_any_liquid(self.get_entity().bounding_box.load())
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        self.entity
            .finalize_zombie_spawn(self, world, reason, group_data)
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        self.entity.do_hurt_target(self, target)
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &RegionalDifficulty,
    ) {
        let weapon = if self.get_random().random_range(0..GOLDEN_SPEAR_ODDS) == 0 {
            &Item::GOLDEN_SPEAR
        } else {
            &Item::GOLDEN_SWORD
        };
        self.get_mob_entity()
            .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, weapon));
    }

    fn apply_mob_target(&self, target: Option<Arc<dyn EntityBase>>) {
        if self.get_mob_entity().get_target().is_none() && target.is_some() {
            self.play_first_anger_sound_in.store(
                rand::random_range(FIRST_ANGER_SOUND_DELAY),
                Ordering::Relaxed,
            );
            self.ticks_until_next_alert
                .store(rand::random_range(ALERT_INTERVAL), Ordering::Relaxed);
        }
        self.get_mob_entity().set_target(target);
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.update_attacking_speed();
        if self.is_angry() {
            self.maybe_play_first_anger_sound();
        }
        self.update_persistent_anger();
        if let Some(target) = self.get_mob_entity().get_target() {
            self.maybe_alert_others(&target);
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.entity.write_nbt(nbt);
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.entity.read_nbt(self, nbt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::entity::mob::spawn::finalize_spawn;
    use crate::entity::r#type::from_type;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use uuid::Uuid;

    fn expected_weapon_modifier(
        stack: &ItemStack,
        attr: &Attributes,
    ) -> Result<Modifier, Box<dyn std::error::Error>> {
        use pumpkin_data::data_component_impl::{AttributeModifiersImpl, Operation};

        let component = stack
            .get_data_component::<AttributeModifiersImpl>()
            .ok_or("missing AttributeModifiers")?;
        let found = component
            .attribute_modifiers
            .iter()
            .find(|m| m.r#type == attr)
            .ok_or("missing weapon attribute modifier")?;
        Ok(Modifier {
            id: found.id.to_string(),
            amount: found.amount,
            operation: match found.operation {
                Operation::AddValue => ModifierOperation::Add,
                Operation::AddMultipliedBase => ModifierOperation::MultiplyBase,
                Operation::AddMultipliedTotal => ModifierOperation::MultiplyTotal,
            },
        })
    }

    fn assert_weapon_attributes(
        living: &crate::entity::living::LivingEntity,
        expected_damage: &Modifier,
        expected_speed: &Modifier,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let attributes = living
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let attack_damage = attributes
            .get(&Attributes::ATTACK_DAMAGE.id)
            .ok_or("missing ATTACK_DAMAGE")?;
        assert_eq!(
            attack_damage
                .modifiers
                .iter()
                .filter(|m| m.id == "minecraft:base_attack_damage")
                .count(),
            1
        );
        assert_eq!(attack_damage.modifiers, vec![expected_damage.clone()]);

        let attack_speed = attributes
            .get(&Attributes::ATTACK_SPEED.id)
            .ok_or("missing ATTACK_SPEED")?;
        assert_eq!(
            attack_speed
                .modifiers
                .iter()
                .filter(|m| m.id == "minecraft:base_attack_speed")
                .count(),
            1
        );
        assert_eq!(attack_speed.modifiers, vec![expected_speed.clone()]);
        Ok(())
    }

    fn assert_converted_piglin(world: &World) -> Result<(), Box<dyn std::error::Error>> {
        let entities = world.entities.load();
        let piglin = entities
            .iter()
            .find(|entity| entity.get_entity().entity_type == &EntityType::ZOMBIFIED_PIGLIN)
            .ok_or("expected lightning-converted zombified piglin")?;
        let living = piglin
            .get_living_entity()
            .ok_or("expected living zombified piglin")?;
        let held = living.held_item_from_equipment();
        let expected_damage = expected_weapon_modifier(&held, &Attributes::ATTACK_DAMAGE)?;
        let expected_speed = expected_weapon_modifier(&held, &Attributes::ATTACK_SPEED)?;
        let attributes = living
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let attack_damage = attributes
            .get(&Attributes::ATTACK_DAMAGE.id)
            .ok_or("missing ATTACK_DAMAGE")?;
        assert_eq!(
            attack_damage
                .modifiers
                .iter()
                .filter(|m| m.id == "minecraft:base_attack_damage")
                .count(),
            1
        );
        assert_eq!(
            attack_damage
                .modifiers
                .iter()
                .find(|m| m.id == "minecraft:base_attack_damage"),
            Some(&expected_damage)
        );
        assert_eq!(
            attack_damage
                .modifiers
                .iter()
                .find(|m| m.id == "minecraft:effect.strength"),
            Some(&Modifier {
                id: "minecraft:effect.strength".to_string(),
                amount: 3.0,
                operation: ModifierOperation::Add,
            })
        );
        assert!(
            attack_damage
                .permanent_modifiers
                .contains(&"minecraft:effect.strength".to_string())
        );
        let attack_speed = attributes
            .get(&Attributes::ATTACK_SPEED.id)
            .ok_or("missing ATTACK_SPEED")?;
        assert_eq!(attack_speed.modifiers, vec![expected_speed]);
        drop(attributes);
        assert!(
            (living.get_attribute_value(&Attributes::ATTACK_DAMAGE)
                - (5.0 + 3.0 + expected_damage.amount))
                .abs()
                < 1.0e-6
        );
        Ok(())
    }

    #[tokio::test]
    async fn finalize_spawn_equips_golden_weapon_and_applies_weapon_attributes()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let entity = from_type(
            &EntityType::ZOMBIFIED_PIGLIN,
            Vector3::new(0.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        finalize_spawn(&entity, &world, EntitySpawnReason::Structure, None);

        let mob = entity.get_mob().ok_or("expected Mob")?;
        let living = &mob.get_mob_entity().living_entity;
        let held = living.held_item_from_equipment();
        assert!(
            held.item.id == Item::GOLDEN_SWORD.id || held.item.id == Item::GOLDEN_SPEAR.id,
            "expected golden sword or golden spear, got {}",
            held.item.registry_key
        );
        let expected_damage = expected_weapon_modifier(&held, &Attributes::ATTACK_DAMAGE)?;
        let expected_speed = expected_weapon_modifier(&held, &Attributes::ATTACK_SPEED)?;

        assert_weapon_attributes(living, &expected_damage, &expected_speed)?;

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn lightning_conversion_weapon_preserves_effect_modifiers()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::lightning::LightningBoltEntity;
        use crate::entity::passive::pig::PigEntity;
        use pumpkin_data::effect::StatusEffect;
        use pumpkin_data::potion::Effect;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));
        let strength = Effect::new(&StatusEffect::STRENGTH, 200, 0);
        assert!(
            pig.get_living_entity()
                .ok_or("expected living pig")?
                .add_effect(strength)
        );
        let lightning = LightningBoltEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::LIGHTNING_BOLT,
        ));
        pig.mob_on_lightning_strike(pig.as_ref(), &lightning);

        assert_converted_piglin(&world)?;

        world.level.shutdown().await;
        Ok(())
    }
}
