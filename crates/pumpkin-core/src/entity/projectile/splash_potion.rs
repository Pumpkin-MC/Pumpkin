use crate::entity::effects::EffectSource;
use crate::entity::projectile::owner::ProjectileOwner;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

use crate::item::potion::PotionContents;
use crate::{
    entity::{Entity, EntityBase, projectile::ThrownItemEntity},
    server::Server,
    world::World,
};
use pumpkin_data::block_properties::{
    CampfireLikeProperties, CandleCakeProperties, CandleLikeProperties,
};
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::world::WorldEvent;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

const GRAVITY: f64 = 0.05;

pub struct SplashPotionEntity {
    pub thrown: ThrownItemEntity,
    pub item_stack: RwLock<ItemStack>,
}

impl SplashPotionEntity {
    pub fn new(entity: Entity) -> Self {
        entity.set_velocity(Vector3::new(0.0, 0.1, 0.0));
        let thrown = ThrownItemEntity {
            entity,
            owner: ProjectileOwner::none(),
            gravity: GRAVITY,
        };

        Self {
            thrown,
            item_stack: RwLock::new(ItemStack::new(1, &pumpkin_data::item::Item::SPLASH_POTION)),
        }
    }

    pub fn new_shot(entity: Entity, shooter: &Entity) -> Self {
        let thrown = ThrownItemEntity::new(entity, shooter, GRAVITY);
        thrown.entity.set_velocity(Vector3::new(0.0, 0.1, 0.0));
        Self {
            thrown,
            item_stack: RwLock::new(ItemStack::new(1, &pumpkin_data::item::Item::SPLASH_POTION)),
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

const SPLASH_RANGE: f64 = 4.0;
const SPLASH_RANGE_SQ: f64 = SPLASH_RANGE * SPLASH_RANGE;
/// The search box around the potion, vanilla `inflate(4.0, 2.0, 4.0)`.
pub(crate) const SPLASH_SEARCH_XZ: f64 = 4.0;
pub(crate) const SPLASH_SEARCH_Y: f64 = 2.0;

/// The break sound is its own world event, separate from the particles, and a silent potion skips it.
pub(crate) fn play_break_sound(
    entity: &Entity,
    world: &World,
    has_instant: bool,
    block_pos: BlockPos,
) {
    if entity.silent.load(Ordering::Relaxed) {
        return;
    }
    let sound = if has_instant {
        WorldEvent::SoundInstantPotionSplash
    } else {
        WorldEvent::SoundSpellPotionSplash
    };
    world.sync_world_event(sound, block_pos, 0);
}

fn potion_has_tag(stack: &ItemStack, tag: pumpkin_data::tag::Tag) -> bool {
    let (names, ids) = tag;
    stack
        .get_data_component::<pumpkin_data::data_component_impl::PotionContentsImpl>()
        .and_then(|contents| contents.potion_id)
        .and_then(|id| u8::try_from(id).ok())
        .and_then(pumpkin_data::potion::Potion::from_id)
        .is_some_and(|potion| names.contains(&potion.name) || ids.contains(&u16::from(potion.id)))
}

pub(crate) fn hurts_water_sensitive_entities(stack: &ItemStack) -> bool {
    potion_has_tag(
        stack,
        pumpkin_data::tag::Potion::MINECRAFT_HURTS_WATER_SENSITIVE_ENTITIES,
    )
}

fn rehydrates_axolotls(stack: &ItemStack) -> bool {
    potion_has_tag(
        stack,
        pumpkin_data::tag::Potion::MINECRAFT_REHYDRATES_AXOLOTLS,
    )
}

pub(crate) fn rehydrate_axolotls_around(
    world: &Arc<crate::world::World>,
    stack: &ItemStack,
    search_box: &BoundingBox,
) {
    if !rehydrates_axolotls(stack) {
        return;
    }
    for entity in world.get_all_at_box(search_box) {
        if let Some(axolotl) = entity
            .cast_any()
            .downcast_ref::<crate::entity::passive::axolotl::AxolotlEntity>()
        {
            axolotl.rehydrate();
        }
    }
}

/// Vanilla `AbstractThrownPotion.douseFire`: removes fire, puts out candles and campfires.
fn douse_fire(potion: &dyn EntityBase, world: &Arc<crate::world::World>, pos: &BlockPos) {
    let (block, state) = world.get_block_and_state(pos);
    if block.has_tag(&tag::Block::MINECRAFT_FIRE) {
        world.break_block_if_state(
            pos,
            state.id,
            BlockFlags::NOTIFY_ALL | BlockFlags::SKIP_DROPS,
            Some(potion),
        );
    } else if block.has_tag(&tag::Block::MINECRAFT_CANDLES)
        || block.has_tag(&tag::Block::MINECRAFT_CANDLE_CAKES)
    {
        // Vanilla `AbstractCandleBlock.extinguish`.
        let unlit = if block.has_tag(&tag::Block::MINECRAFT_CANDLES) {
            let mut props = CandleLikeProperties::from_state_id(state.id);
            props.lit.then(|| {
                props.lit = false;
                props.to_state_id(block)
            })
        } else {
            let mut props = CandleCakeProperties::from_state_id(state.id);
            props.lit.then(|| {
                props.lit = false;
                props.to_state_id(block)
            })
        };
        if let Some(unlit) = unlit {
            world.set_block_state(pos, unlit, BlockFlags::NOTIFY_ALL);
            let center = pos.to_centered_f64();
            world.play_sound(Sound::BlockCandleExtinguish, SoundCategory::Blocks, &center);
            world.emit_game_event(GameEvent::BlockChange.name(), center);
        }
    } else if block.has_tag(&tag::Block::MINECRAFT_CAMPFIRES) {
        let mut props = CampfireLikeProperties::from_state_id(state.id);
        if props.lit {
            // Vanilla `CampfireBlock.douse`.
            world.sync_world_event(WorldEvent::SoundExtinguishFire, *pos, 0);
            world.emit_game_event(GameEvent::BlockChange.name(), pos.to_centered_f64());
            props.lit = false;
            world.set_block_state(pos, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
        }
    }
}

/// Vanilla `AbstractThrownPotion.onHitBlock`: a fire dousing potion puts out the block in front
/// of the hit face, the hit block and the four blocks beside the first.
pub(crate) fn douse_fire_on_block_hit(
    potion: &dyn EntityBase,
    world: &Arc<crate::world::World>,
    hit: &crate::entity::projectile::ProjectileHit,
    stack: &ItemStack,
) {
    let crate::entity::projectile::ProjectileHit::Block { pos, face, .. } = hit else {
        return;
    };
    if !potion_has_tag(stack, pumpkin_data::tag::Potion::MINECRAFT_DOUSES_FIRE) {
        return;
    }
    let effect_pos = pos.offset(face.to_offset());
    douse_fire(potion, world, &effect_pos);
    douse_fire(potion, world, pos);
    for offset in HORIZONTAL_OFFSETS {
        douse_fire(potion, world, &effect_pos.offset(offset));
    }
}

/// Vanilla `Direction.Plane.HORIZONTAL`: north, east, south, west.
const HORIZONTAL_OFFSETS: [Vector3<i32>; 4] = [
    Vector3::new(0, 0, -1),
    Vector3::new(1, 0, 0),
    Vector3::new(0, 0, 1),
    Vector3::new(-1, 0, 0),
];

/// Vanilla `LivingEntity.isAffectedByPotions`, plus the spectator filter of `getEntitiesOfClass`.
pub(crate) fn is_affected_by_potions(entity: &dyn EntityBase) -> bool {
    entity
        .get_living_entity()
        .is_some_and(|living| !living.is_dead_or_dying())
        && *entity.get_entity().entity_type != EntityType::ARMOR_STAND
        && !entity.is_spectator()
}

/// Vanilla `AABB.distanceToSqr(AABB)`: zero when the boxes touch.
fn box_distance_sq(a: &BoundingBox, b: &BoundingBox) -> f64 {
    let gap = |a_min: f64, a_max: f64, b_min: f64, b_max: f64| {
        (a_min - b_max).max(b_min - a_max).max(0.0)
    };
    let dx = gap(a.min.x, a.max.x, b.min.x, b.max.x);
    let dy = gap(a.min.y, a.max.y, b.min.y, b.max.y);
    let dz = gap(a.min.z, a.max.z, b.min.z, b.max.z);
    dx * dx + dy * dy + dz * dz
}

/// Vanilla `ThrownSplashPotion.onHitAsPotion` strength: full when touching, none from 4 blocks.
fn splash_scale(potion_box: &BoundingBox, target_box: &BoundingBox) -> Option<f64> {
    let dist_sq = box_distance_sq(potion_box, target_box);
    (dist_sq < SPLASH_RANGE_SQ).then(|| 1.0 - dist_sq.sqrt() / SPLASH_RANGE)
}

/// Hurts water sensitive entities and puts out burning ones within splash range.
pub(crate) fn affect_entities_around(
    potion: &dyn EntityBase,
    world: &Arc<crate::world::World>,
    stack: &ItemStack,
    owner: Option<&dyn EntityBase>,
) {
    let hurts_water_sensitive = hurts_water_sensitive_entities(stack);
    let extinguishes = potion_has_tag(
        stack,
        pumpkin_data::tag::Potion::MINECRAFT_EXTINGUISHES_ENTITIES,
    );
    if !hurts_water_sensitive && !extinguishes {
        return;
    }
    let potion_entity = potion.get_entity();
    let potion_pos = potion_entity.pos.load();
    let search_box = potion_entity.bounding_box.load().expand(
        SPLASH_SEARCH_XZ,
        SPLASH_SEARCH_Y,
        SPLASH_SEARCH_XZ,
    );
    for entity in world.get_all_at_box(&search_box) {
        if entity.get_living_entity().is_none()
            || !(entity.is_sensitive_to_water() || entity.is_on_fire())
            || entity
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&potion_pos)
                >= SPLASH_RANGE_SQ
        {
            continue;
        }
        if hurts_water_sensitive && entity.is_sensitive_to_water() {
            entity.damage_with_context(
                entity.as_ref(),
                1.0,
                pumpkin_data::damage::DamageType::INDIRECT_MAGIC,
                None,
                Some(potion),
                owner,
            );
        }
        // Health counts, so a target the water just killed isn't put out.
        if extinguishes
            && entity.is_on_fire()
            && entity
                .get_living_entity()
                .is_some_and(crate::entity::living::LivingEntity::is_alive)
        {
            entity.extinguish_fire();
        }
    }
}

impl EntityBase for SplashPotionEntity {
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

        // Sync the item stack
        entity.set_synced_data(
            pumpkin_data::tracked_data::splash_potion::ITEM_STACK,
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

    fn on_hit(&self, hit: crate::entity::projectile::ProjectileHit) {
        let world = self.get_entity().world.load();
        let hit_pos = hit.hit_pos();
        let stack = self
            .item_stack
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        douse_fire_on_block_hit(self, &world, &hit, &stack);

        let effects = PotionContents::read_potion_effects(&stack);
        let owner = self.thrown.owner.get(&world);

        let entity = self.get_entity();
        let potion_box = entity
            .bounding_box
            .load()
            .shift(hit_pos.sub(&entity.pos.load()));
        let search_box = potion_box.expand(SPLASH_SEARCH_XZ, SPLASH_SEARCH_Y, SPLASH_SEARCH_XZ);
        rehydrate_axolotls_around(&world, &stack, &search_box);
        affect_entities_around(self, &world, &stack, owner.as_deref());

        let block_pos = BlockPos::floored_v(hit_pos);
        let has_instant = PotionContents::has_instant_effects(&stack);
        let event_id = if has_instant {
            WorldEvent::ParticlesInstantPotionSplash
        } else {
            WorldEvent::ParticlesSpellPotionSplash
        };
        world.sync_world_event(event_id, block_pos, PotionContents::color(&stack, &effects));
        play_break_sound(entity, &world, has_instant, block_pos);

        if effects.is_empty() {
            return;
        }
        let margin = super::compute_margin(entity);
        let mut affected: Vec<_> = world
            .get_all_at_box(&search_box)
            .into_iter()
            .filter(|target| is_affected_by_potions(target.as_ref()))
            .filter_map(|target| {
                let target_box = target.get_entity().bounding_box.load().expand_all(margin);
                splash_scale(&potion_box, &target_box).map(|scale| (target, scale))
            })
            .collect();
        if let Some(server) = world.server.upgrade() {
            let affected_ids = affected
                .iter()
                .map(|(target, _)| target.get_entity().entity_id)
                .collect();
            let event = server.plugin_manager.fire_blocking(
                &server,
                crate::plugin::api::events::entity::potion_splash::PotionSplashEvent::new(
                    entity.entity_id,
                    block_pos,
                    stack.item.registry_key.to_string(),
                    affected_ids,
                ),
            );
            if event.cancelled {
                return;
            }
            affected.retain(|(target, _)| {
                event
                    .affected_entities
                    .contains(&target.get_entity().entity_id)
            });
        }

        let duration_scale = PotionContents::duration_scale(&stack);
        let effect_source: &dyn EntityBase = owner.as_deref().unwrap_or(self);
        for (target, scale) in affected {
            if let Some(living) = target.get_living_entity() {
                PotionContents::apply_splash_effects_to(
                    living,
                    effects.clone(),
                    scale,
                    duration_scale,
                    Some(EffectSource {
                        direct: self,
                        owner: owner.as_deref(),
                    }),
                    Some(effect_source),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use pumpkin_data::{
        data_component::DataComponent, data_component_impl::PotionContentsImpl, entity::EntityType,
        item::Item, potion::Potion,
    };

    use super::*;
    use crate::entity::{ai::test_support::world, passive::axolotl::AxolotlEntity};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn potion_stack(potion: &Potion) -> ItemStack {
        ItemStack::new_with_component(
            1,
            &Item::SPLASH_POTION,
            vec![(
                DataComponent::PotionContents,
                Some(Box::new(PotionContentsImpl {
                    potion_id: Some(i32::from(potion.id)),
                    custom_color: None,
                    custom_effects: Vec::new(),
                    custom_name: None,
                }) as Box<_>),
            )],
        )
    }

    fn axolotl_at(world: &Arc<crate::world::World>, x: f64, y: f64) -> Arc<AxolotlEntity> {
        let axolotl = AxolotlEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, y, 0.0),
            &EntityType::AXOLOTL,
        ));
        axolotl
            .get_entity()
            .air_supply
            .store(100, Ordering::Relaxed);
        world.spawn_entity(axolotl.clone());
        axolotl
    }

    #[test]
    fn splash_strength_uses_the_gap_between_boxes() {
        let potion = BoundingBox::new(
            Vector3::new(-0.125, 0.0, -0.125),
            Vector3::new(0.125, 0.25, 0.125),
        );
        let target_at = |x: f64| {
            BoundingBox::new(
                Vector3::new(x - 0.3, 0.0, -0.3),
                Vector3::new(x + 0.3, 1.8, 0.3),
            )
        };
        assert_eq!(splash_scale(&potion, &target_at(0.3)), Some(1.0));
        // The centre is 2.425 away but the gap is 2.0.
        assert_eq!(splash_scale(&potion, &target_at(2.425)), Some(0.5));
        assert_eq!(splash_scale(&potion, &target_at(4.425)), None);
    }

    #[tokio::test]
    async fn a_thrown_water_potion_rehydrates_the_axolotls_it_lands_next_to() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let throw = |stack: ItemStack| {
            let potion = SplashPotionEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.0, 64.0, 0.0),
                &EntityType::SPLASH_POTION,
            ));
            *potion
                .item_stack
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
            potion.on_hit(crate::entity::projectile::ProjectileHit::Block {
                pos: BlockPos(Vector3::new(0, 63, 0)),
                face: pumpkin_data::BlockDirection::Up,
                hit_pos: Vector3::new(0.0, 64.0, 0.0),
                normal: Vector3::new(0.0, 1.0, 0.0),
                world_border: false,
            });
        };
        let air =
            |axolotl: &Arc<AxolotlEntity>| axolotl.get_entity().air_supply.load(Ordering::Relaxed);
        let near = axolotl_at(&world, 2.0, 64.0);
        let far = axolotl_at(&world, 9.0, 64.0);

        throw(potion_stack(&Potion::AWKWARD));
        let awkward = (air(&near), air(&far));
        throw(potion_stack(&Potion::WATER));
        let water = (air(&near), air(&far));
        near.get_entity().air_supply.store(100, Ordering::Relaxed);
        let lingering = super::super::lingering_potion::LingeringPotionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::LINGERING_POTION,
        ));
        lingering.set_item_stack(potion_stack(&Potion::WATER));
        lingering.on_hit(crate::entity::projectile::ProjectileHit::Block {
            pos: BlockPos(Vector3::new(0, 63, 0)),
            face: pumpkin_data::BlockDirection::Up,
            hit_pos: Vector3::new(0.0, 64.0, 0.0),
            normal: Vector3::new(0.0, 1.0, 0.0),
            world_border: false,
        });
        let lingering_water = (air(&near), air(&far));
        world.level.shutdown().await;

        assert_eq!(awkward, (100, 100));
        assert_eq!(water, (1900, 100));
        assert_eq!(lingering_water, (1900, 100));
        Ok(())
    }
}
