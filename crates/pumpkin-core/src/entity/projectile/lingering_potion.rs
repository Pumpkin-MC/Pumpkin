use crate::entity::projectile::owner::ProjectileOwner;
use std::sync::RwLock;

use crate::entity::projectile::splash_potion::{
    SPLASH_SEARCH_XZ, SPLASH_SEARCH_Y, affect_entities_around, douse_fire_on_block_hit,
    play_break_sound, rehydrate_axolotls_around,
};
use crate::item::potion::PotionContents;
use crate::{
    entity::{Entity, EntityBase, projectile::ThrownItemEntity},
    server::Server,
};
use pumpkin_data::entity::EntityStatus;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::world::WorldEvent;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use uuid::Uuid;

const GRAVITY: f64 = 0.05;

pub struct LingeringPotionEntity {
    pub thrown: ThrownItemEntity,
    pub item_stack: RwLock<ItemStack>,
}

impl LingeringPotionEntity {
    pub fn new(entity: Entity) -> Self {
        entity.set_velocity(Vector3::new(0.0, 0.1, 0.0));
        let thrown = ThrownItemEntity {
            entity,
            owner: ProjectileOwner::none(),
            gravity: GRAVITY,
        };

        Self {
            thrown,
            item_stack: RwLock::new(ItemStack::new(
                1,
                &pumpkin_data::item::Item::LINGERING_POTION,
            )),
        }
    }

    pub fn new_shot(entity: Entity, shooter: &Entity) -> Self {
        let thrown = ThrownItemEntity::new(entity, shooter, GRAVITY);
        thrown.entity.set_velocity(Vector3::new(0.0, 0.1, 0.0));
        Self {
            thrown,
            item_stack: RwLock::new(ItemStack::new(
                1,
                &pumpkin_data::item::Item::LINGERING_POTION,
            )),
        }
    }

    pub fn set_item_stack(&self, item_stack: ItemStack) {
        let mut write = self
            .item_stack
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *write = item_stack;
    }
}

impl EntityBase for LingeringPotionEntity {
    fn hurt_knockback_direction(&self, hurt: &Entity) -> Option<(f64, f64)> {
        super::knockback_away_from(self.get_entity(), hurt)
    }

    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.thrown.owner)
    }

    fn init_data_tracker(&self) {
        let entity = self.get_entity();
        let stack = self
            .item_stack
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // Sync the item stack so the client renders the correct potion type
        entity.set_synced_data(
            pumpkin_data::tracked_data::lingering_potion::ITEM_STACK,
            pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer::from(stack.clone()),
        );
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        self.thrown.process_tick(caller, server);
    }

    fn get_entity(&self) -> &Entity {
        self.thrown.get_entity()
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }
    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    /// Vanilla `AbstractThrownPotion.onHit` with `ThrownLingeringPotion.onHitAsPotion`.
    fn on_hit(&self, hit: crate::entity::projectile::ProjectileHit) {
        let world = self.get_entity().world.load();
        let hit_pos = hit.hit_pos();
        let stack = self
            .item_stack
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        douse_fire_on_block_hit(self, &world, &hit, &stack);

        // Play impact particles
        world.send_entity_status(self.get_entity(), EntityStatus::Death, ActorEventID::Death);

        let effects = PotionContents::read_potion_effects(&stack);

        let owner = self.thrown.owner.get(&world);
        affect_entities_around(self, &world, &stack, owner.as_deref());
        let search_box = self.get_entity().bounding_box.load().expand(
            SPLASH_SEARCH_XZ,
            SPLASH_SEARCH_Y,
            SPLASH_SEARCH_XZ,
        );
        rehydrate_axolotls_around(&world, &stack, &search_box);

        let block_pos = BlockPos::floored_v(hit_pos);
        let has_instant = PotionContents::has_instant_effects(&stack);
        let event_id = if has_instant {
            WorldEvent::ParticlesInstantPotionSplash
        } else {
            WorldEvent::ParticlesSpellPotionSplash
        };
        world.sync_world_event(event_id, block_pos, PotionContents::color(&stack, &effects));
        play_break_sound(self.get_entity(), &world, has_instant, block_pos);

        if effects.is_empty() {
            return;
        }

        if let Some(server) = world.server.upgrade() {
            let mut event = crate::plugin::api::events::entity::lingering_potion_splash::LingeringPotionSplashEvent::new(
                self.get_entity().entity_id,
                block_pos,
                stack.item.registry_key.to_string(),
            );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }

        // A cloud from an entity hit sits at that entity's feet.
        let cloud_pos = match &hit {
            crate::entity::projectile::ProjectileHit::Entity { entity, .. } => {
                entity.get_entity().pos.load()
            }
            crate::entity::projectile::ProjectileHit::Block { .. } => hit_pos,
        };
        let cloud_entity = crate::entity::Entity::from_uuid(
            Uuid::new_v4(),
            world.clone(),
            cloud_pos,
            &pumpkin_data::entity::EntityType::AREA_EFFECT_CLOUD,
        );
        let living_owner = owner
            .as_deref()
            .filter(|owner| owner.get_living_entity().is_some())
            .map(EntityBase::get_entity);
        let cloud = crate::entity::area_effect_cloud::AreaEffectCloudEntity::create_lingering(
            cloud_entity,
            stack,
            effects,
            living_owner,
        );

        world.spawn_entity(cloud);
    }
}
