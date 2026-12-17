mod ai;

use std::sync::Arc;

use pumpkin_data::BlockState;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use crate::entity::{
    Entity, EntityBase,
    ai::brain::{
        Brain, BrainState,
        memory::{GlobalPos, PackedMemories, types},
    },
    mob::{
        Mob, MobEntity, MobMetadata,
        abstract_piglin::{self, AbstractPiglinData},
        equipment::RegionalDifficulty,
        piglin_ai::PiglinAi,
        spawn::{EntitySpawnReason, SpawnGroupData},
    },
};
use crate::world::World;

pub struct PiglinBruteEntity {
    pub mob_entity: MobEntity,
    pub abstract_piglin: AbstractPiglinData,
}

impl PiglinBruteEntity {
    pub const CONVERSION_TIME: i32 = abstract_piglin::CONVERSION_TIME;

    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        mob_entity.brain_attack_target_filter = Some(|_| true);
        abstract_piglin::init_abstract_piglin(&mob_entity);
        let brute = Arc::new(Self {
            mob_entity,
            abstract_piglin: AbstractPiglinData::default(),
        });
        brute.mob_entity.with_brain(brute.as_ref(), |_| {});
        brute
    }

    #[must_use]
    pub fn is_immune_to_zombification(&self) -> bool {
        self.abstract_piglin.is_immune_to_zombification()
    }

    pub fn set_immune_to_zombification(&self, immune: bool) {
        self.abstract_piglin.set_immune_to_zombification(
            &self.mob_entity,
            tracked_data::piglin_brute::DATA_IMMUNE_TO_ZOMBIFICATION,
            immune,
        );
    }

    #[must_use]
    pub fn is_converting(&self, world: &World) -> bool {
        self.abstract_piglin.is_converting(&self.mob_entity, world)
    }
}

impl Mob for PiglinBruteEntity {
    fn make_brain(&self, packed: &PackedMemories) -> Brain {
        ai::make_brain(self, packed)
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        if let Some(dimension) = Dimension::from_name(world.dimension.minecraft_name) {
            let home = GlobalPos::new(dimension, self.get_entity().block_pos.load());
            self.mob_entity
                .with_brain(self, |brain| brain.set(types::HOME, home));
        }
        let difficulty = RegionalDifficulty::at(world, self.get_entity().pos.load());
        self.populate_default_equipment_slots(world, &difficulty);
        self.finalize_spawn_super(group_data)
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &RegionalDifficulty,
    ) {
        self.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::GOLDEN_AXE),
        );
    }

    fn on_damage_with_context(
        &self,
        _damage_type: pumpkin_data::damage::DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if let Some(attacker) = cause.or(source)
            && attacker.get_living_entity().is_some()
            && attacker.get_entity().entity_type != &EntityType::PIGLIN
            && attacker.get_entity().entity_type != &EntityType::PIGLIN_BRUTE
        {
            PiglinAi::maybe_retaliate(self, &self.get_entity().world.load_full(), attacker);
        }
        true
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        EntityType::PIGLIN_BRUTE.ambient_sound
    }

    fn play_ambient_sound(&self) {
        if PiglinAi::is_idle(self)
            && let Some(sound) = self.get_ambient_sound()
        {
            self.make_sound(sound);
        }
    }

    fn wants_to_pick_up(&self, stack: &ItemStack, _brain: Option<&BrainState>) -> bool {
        stack.item.id == Item::GOLDEN_AXE.id && self.can_hold_item(stack)
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityPiglinBruteStep, 0.15, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn mob_metadata(&self) -> Option<MobMetadata> {
        self.abstract_piglin.metadata(
            &self.mob_entity,
            tracked_data::piglin_brute::DATA_IMMUNE_TO_ZOMBIFICATION,
        )
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        if self.is_immune_to_zombification() {
            entity.set_synced_data(
                tracked_data::piglin_brute::DATA_IMMUNE_TO_ZOMBIFICATION,
                true,
            );
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.abstract_piglin.write_nbt(nbt);
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.abstract_piglin.read_nbt(
            &self.mob_entity,
            tracked_data::piglin_brute::DATA_IMMUNE_TO_ZOMBIFICATION,
            nbt,
        );
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.mob_entity.tick_brain(self);
        ai::update_activity(self);
        abstract_piglin::tick_overworld_conversion(
            self,
            &self.abstract_piglin,
            || Self::make_sound(self, Sound::EntityPiglinBruteConvertedToZombified),
            || abstract_piglin::finish_zombification(self),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::brain::sensing::DEFAULT_SCAN_RATE;
    use crate::entity::ai::test_support::{
        java_sound_recipient, server_with_saved_world, world_in_dimension,
    };
    use crate::entity::mob::piglin::PiglinEntity;
    use crate::entity::r#type::from_type;
    use pumpkin_data::damage::DamageType;
    use pumpkin_util::math::vector3::Vector3;
    use uuid::Uuid;

    use crate::plugin::{
        EventPriority, EventRwHandler,
        api::events::entity::entity_target::{EntityTargetEvent, TargetReason},
    };
    use crate::server::Server;
    use futures::future::BoxFuture;
    use std::sync::Mutex;

    #[derive(Default)]
    struct VetoFirstTarget(Mutex<Vec<TargetReason>>);

    impl EventRwHandler<EntityTargetEvent> for VetoFirstTarget {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityTargetEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.target_id.is_some() {
                    let mut calls = self
                        .0
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    event.cancelled = calls.is_empty();
                    calls.push(event.reason);
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vetoed_brute_retries_immediately_when_the_same_target_attacks() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server_with_saved_world(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let brute = brute_in(&world, 0.5);
        let attacker = from_type(
            &EntityType::WITHER_SKELETON,
            Vector3::new(2.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        assert!(world.spawn_entity(brute.clone()));
        assert!(world.spawn_entity(attacker.clone()));
        let listener = Arc::new(VetoFirstTarget::default());
        srv.plugin_manager
            .register_blocking::<EntityTargetEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        // Let both sensors scan, then keep the world clock inside the retry cooldown.
        for _ in 0..2 * DEFAULT_SCAN_RATE + 3 {
            brute.custom_server_ai_step(brute.as_ref());
        }
        assert!(brute.mob_entity.get_target().is_none());
        brute.on_damage_with_context(DamageType::MOB_ATTACK, None, Some(attacker.as_ref()));
        brute.custom_server_ai_step(brute.as_ref());
        assert!(
            brute
                .mob_entity
                .get_target()
                .is_some_and(|target| Arc::ptr_eq(&target, &attacker))
        );
        assert_eq!(
            *listener
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            [
                TargetReason::ClosestEntity,
                TargetReason::TargetAttackedEntity
            ]
        );
        srv.shutdown().await;
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn brute_in(world: &Arc<World>, x: f64) -> Arc<PiglinBruteEntity> {
        PiglinBruteEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0, 0.5),
            &EntityType::PIGLIN_BRUTE,
        ))
    }

    #[tokio::test]
    async fn plugin_can_set_a_target_before_spawn_finalization_or_ai_ticks() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let brute = brute_in(&world, 0.5);
        let target = from_type(
            &EntityType::ZOMBIE,
            Vector3::new(1.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        brute.mob_entity.set_target(Some(target.clone()));
        assert!(
            brute
                .mob_entity
                .get_target()
                .is_some_and(|current| Arc::ptr_eq(&current, &target))
        );
        Ok(())
    }

    #[tokio::test]
    async fn structure_home_survives_reload_away_from_spawn() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let brute = brute_in(&world, -3.5);
        brute.finalize_spawn(&world, EntitySpawnReason::Structure, None);
        assert_eq!(
            brute
                .mob_entity
                .living_entity
                .held_item(brute.as_ref())
                .item
                .id,
            Item::GOLDEN_AXE.id
        );
        let mut saved = NbtCompound::new();
        brute.write_custom_nbt(&mut saved);
        let loaded = brute_in(&world, 16.5);
        loaded.read_custom_nbt(&saved);
        let home = loaded
            .mob_entity
            .with_brain(loaded.as_ref(), |brain| brain.get(types::HOME).copied());
        assert_eq!(
            home,
            Some(GlobalPos::new(
                &Dimension::THE_NETHER,
                BlockPos::new(-4, 64, 0)
            ))
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gold_does_not_deter_a_brute_and_retaliation_overrides_the_player() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server_with_saved_world(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let brute = brute_in(&world, 0.5);
        let piglin = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(2.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        let attacker = from_type(
            &EntityType::ZOMBIE,
            Vector3::new(3.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        let nemesis = from_type(
            &EntityType::WITHER_SKELETON,
            Vector3::new(1.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        assert!(world.spawn_entity(nemesis.clone()));
        assert!(world.spawn_entity(brute.clone()));
        assert!(world.spawn_entity(piglin.clone()));
        assert!(world.spawn_entity(attacker.clone()));
        let (player, _stream) = java_sound_recipient(&srv, &world, "GoldArmor")?;
        player.get_entity().pos.store(Vector3::new(4.5, 64.0, 0.5));
        player.get_entity().refresh_dimensions();
        player
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(&EquipmentSlot::FEET, ItemStack::new(1, &Item::GOLDEN_BOOTS));
        for _ in 0..2 * DEFAULT_SCAN_RATE {
            brute.custom_server_ai_step(brute.as_ref());
        }
        assert_eq!(
            brute.mob_entity.with_brain(brute.as_ref(), |brain| brain
                .get(types::NEAREST_VISIBLE_NEMESIS)
                .map(|target| target.get_entity().entity_uuid)),
            Some(nemesis.get_entity().entity_uuid)
        );
        let target = || {
            brute
                .mob_entity
                .get_target()
                .map(|target| target.get_entity().entity_uuid)
        };
        assert_eq!(target(), Some(player.get_entity().entity_uuid));
        assert!(brute.mob_entity.is_attacking());
        brute.on_damage_with_context(DamageType::MOB_ATTACK, None, Some(piglin.as_ref()));
        assert!(
            !brute
                .mob_entity
                .brain_has_memory_value(types::ANGRY_AT.id())
        );
        // Both attackers are one block from the listening piglin. A tie favors the new one.
        piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.set(types::ANGRY_AT, nemesis.get_entity().entity_uuid);
        });
        assert!(brute.damage_with_context(
            brute.as_ref(),
            2.0,
            DamageType::MOB_ATTACK,
            None,
            Some(attacker.as_ref()),
            Some(attacker.as_ref())
        ));
        let uuid = attacker.get_entity().entity_uuid;
        assert_eq!(
            piglin
                .mob_entity
                .with_brain(piglin.as_ref(), |brain| brain.get(types::ANGRY_AT).copied()),
            Some(uuid)
        );
        brute.custom_server_ai_step(brute.as_ref());
        assert!(!brute.mob_entity.is_attacking());
        brute.custom_server_ai_step(brute.as_ref());
        assert_eq!(target(), Some(uuid));
        srv.shutdown().await;
        Ok(())
    }
}
