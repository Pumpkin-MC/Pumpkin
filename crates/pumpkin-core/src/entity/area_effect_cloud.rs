use crate::entity::effects::EffectSource;
use crate::plugin::api::events::entity::AreaEffectCloudApplyEvent;
use crate::world::World;
use pumpkin_data::block_state::PistonBehavior;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::{
    entity::{Entity, EntityBase, projectile::owner::EntityReference},
    server::Server,
};
use pumpkin_data::data_component_impl::PotionContentsImpl;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::effects::INFINITE_DURATION;
use crate::entity::projectile::splash_potion::is_affected_by_potions;
use crate::item::potion::{
    PotionApplicationSource, PotionContents, PotionEffectEntry as EffectEntry,
};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

use crate::entity::{NBTStorage, NBTStorageInit};

/// Vanilla `AreaEffectCloud.DEFAULT_LINGERING_DURATION`.
const LINGERING_DURATION: i32 = 600;
const LINGERING_WAIT_TIME: i32 = 10;
const LINGERING_RADIUS_ON_USE: f32 = -0.5;
/// Vanilla `ARGB.opaque`.
const OPAQUE: i32 = 0xFF << 24;

#[derive(Clone)]
struct ParticleMeta {
    particle_id: pumpkin_protocol::codec::var_int::VarInt,
    data: Box<[u8]>,
}

impl pumpkin_protocol::java::client::play::MetadataSerializer for ParticleMeta {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &pumpkin_util::version::JavaMinecraftVersion,
    ) -> Result<(), pumpkin_protocol::ser::WritingError> {
        use pumpkin_protocol::ser::NetworkWriteExt;
        writer.write_var_int(&self.particle_id)?;
        writer.write_slice(&self.data)
    }
}

/// The effect cloud entity that is spawned where a lingering potion lands.
pub struct AreaEffectCloudEntity {
    pub entity: Entity,
    /// Stored potion item stack (may be empty) to read effects from.
    pub item_stack: Mutex<ItemStack>,
    pub effects: Mutex<Vec<EffectEntry>>,
    /// Vanilla `potionDurationScale`, from the item's `POTION_DURATION_SCALE`.
    pub potion_duration_scale: Mutex<f32>,
    pub radius: Mutex<f32>,
    /// Lifetime after the wait time, or `INFINITE_DURATION`.
    pub duration: Mutex<i32>,
    pub age: Mutex<i32>,
    /// ticks between reapplications to the same entity
    pub reapplication_delay: Mutex<i32>,
    /// Vanilla `victims`: `entity_id` -> age from which it can be affected again.
    pub reapplication_map: Mutex<HashMap<i32, i32>>,
    /// linear radius change per tick
    pub radius_on_tick: Mutex<f32>,
    /// radius change when an entity is affected
    pub radius_on_use: Mutex<f32>,
    /// duration change (ticks) when an entity is affected
    pub duration_on_use: Mutex<i32>,
    /// ticks to wait before the cloud becomes active and applies effects (grace period)
    pub wait_time: Mutex<i32>,
    pub owner: EntityReference,
}

impl AreaEffectCloudEntity {
    pub const DRAGON_BREATH_RADIUS: f32 = 3.0;
    pub const DRAGON_BREATH_END_RADIUS: f32 = 7.0;
    pub const DRAGON_BREATH_DURATION: i32 = 600;
    const DRAGON_BREATH_DURATION_SCALE: f32 = 0.25;
    const MAX_RADIUS: f32 = 32.0;
    const MINIMAL_RADIUS: f32 = 0.5;
    const DEFAULT_RADIUS: f32 = 3.0;
    const DEFAULT_WAIT_TIME: i32 = 20;
    const DEFAULT_REAPPLICATION_DELAY: i32 = 20;
    /// Effects are applied on every fifth tick.
    const TIME_BETWEEN_APPLICATIONS: i32 = 5;
    const HEIGHT: f64 = 0.5;

    #[allow(clippy::new_ret_no_self)]
    pub fn new(entity: Entity) -> Arc<dyn EntityBase> {
        entity
            .no_physics
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let cloud = Self {
            entity,
            item_stack: Mutex::new(ItemStack::new(0, &pumpkin_data::item::Item::GLASS_BOTTLE)),
            effects: Mutex::new(Vec::new()),
            potion_duration_scale: Mutex::new(1.0),
            radius: Mutex::new(Self::DEFAULT_RADIUS),
            duration: Mutex::new(INFINITE_DURATION),
            age: Mutex::new(0),
            reapplication_delay: Mutex::new(Self::DEFAULT_REAPPLICATION_DELAY),
            reapplication_map: Mutex::new(HashMap::new()),
            radius_on_tick: Mutex::new(0.0),
            radius_on_use: Mutex::new(0.0),
            duration_on_use: Mutex::new(0),
            wait_time: Mutex::new(Self::DEFAULT_WAIT_TIME),
            owner: EntityReference::none(),
        };

        Arc::new(cloud)
    }

    /// The radius shrinks to nothing over `duration_in`.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        entity: Entity,
        item_stack: ItemStack,
        effects_in: Vec<EffectEntry>,
        duration_in: i32,
        radius_in: f32,
        reapplication_delay_in: i32,
        wait_time_in: i32,
        radius_on_use_in: f32,
        duration_on_use_in: i32,
    ) -> Arc<dyn EntityBase> {
        Arc::new(Self::build(
            entity,
            item_stack,
            effects_in,
            duration_in,
            radius_in,
            reapplication_delay_in,
            wait_time_in,
            radius_on_use_in,
            duration_on_use_in,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
        entity: Entity,
        item_stack: ItemStack,
        effects_in: Vec<EffectEntry>,
        duration_in: i32,
        radius_in: f32,
        reapplication_delay_in: i32,
        wait_time_in: i32,
        radius_on_use_in: f32,
        duration_on_use_in: i32,
    ) -> Self {
        entity
            .no_physics
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Self {
            entity,
            potion_duration_scale: Mutex::new(PotionContents::duration_scale(&item_stack)),
            item_stack: Mutex::new(item_stack),
            effects: Mutex::new(effects_in),
            radius: Mutex::new(radius_in),
            duration: Mutex::new(duration_in),
            age: Mutex::new(0),
            reapplication_delay: Mutex::new(reapplication_delay_in),
            reapplication_map: Mutex::new(HashMap::new()),
            radius_on_tick: Mutex::new(-radius_in / (duration_in as f32).max(1.0)),
            radius_on_use: Mutex::new(radius_on_use_in),
            duration_on_use: Mutex::new(duration_on_use_in),
            wait_time: Mutex::new(wait_time_in),
            owner: EntityReference::none(),
        }
    }

    /// Vanilla `ThrownLingeringPotion.onHitAsPotion`.
    pub fn create_lingering(
        entity: Entity,
        item_stack: ItemStack,
        effects: Vec<EffectEntry>,
        owner: Option<&Entity>,
    ) -> Arc<dyn EntityBase> {
        let mut cloud = Self::build(
            entity,
            item_stack,
            effects,
            LINGERING_DURATION,
            Self::DEFAULT_RADIUS,
            Self::DEFAULT_REAPPLICATION_DELAY,
            LINGERING_WAIT_TIME,
            LINGERING_RADIUS_ON_USE,
            0,
        );
        cloud.owner = EntityReference::new(owner);
        Arc::new(cloud)
    }

    fn lock<T: Copy>(value: &Mutex<T>) -> T {
        *value
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn store<T>(slot: &Mutex<T>, value: T) {
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = value;
    }

    /// Vanilla `setRadius`: clamped and synced.
    fn set_radius(&self, radius: f32) {
        let radius = radius.clamp(0.0, Self::MAX_RADIUS);
        *self
            .radius
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = radius;
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::area_effect_cloud::RADIUS,
            radius,
        );
    }

    /// Creates a Dragon's Breath cloud matching `DragonFireball.onHit`:
    /// radius grows from `3.0` to `7.0` over `600` ticks and applies Instant Damage II.
    pub fn create_dragon_breath(entity: Entity, owner: Option<&Entity>) -> Arc<dyn EntityBase> {
        entity
            .no_physics
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let radius_per_tick = (Self::DRAGON_BREATH_END_RADIUS - Self::DRAGON_BREATH_RADIUS)
            / Self::DRAGON_BREATH_DURATION as f32;
        Arc::new(Self {
            entity,
            item_stack: Mutex::new(ItemStack::new(0, &pumpkin_data::item::Item::DRAGON_BREATH)),
            potion_duration_scale: Mutex::new(Self::DRAGON_BREATH_DURATION_SCALE),
            effects: Mutex::new(vec![(
                &StatusEffect::INSTANT_DAMAGE,
                1,
                1,
                false,
                true,
                true,
            )]),
            radius: Mutex::new(Self::DRAGON_BREATH_RADIUS),
            duration: Mutex::new(Self::DRAGON_BREATH_DURATION),
            age: Mutex::new(0),
            reapplication_delay: Mutex::new(Self::DEFAULT_REAPPLICATION_DELAY),
            reapplication_map: Mutex::new(HashMap::new()),
            radius_on_tick: Mutex::new(radius_per_tick),
            radius_on_use: Mutex::new(0.0),
            duration_on_use: Mutex::new(0),
            wait_time: Mutex::new(Self::DEFAULT_WAIT_TIME),
            owner: EntityReference::new(owner),
        })
    }
}

impl AreaEffectCloudEntity {
    /// Applies the effects to every living entity in the cloud that is not on cooldown.
    fn apply_to_victims(&self, age: i32, mut radius: f32) {
        let effects = Self::lock_effects(&self.effects);
        {
            let mut victims = self.victims();
            victims.retain(|_, until| age < *until);
            if effects.is_empty() {
                victims.clear();
                return;
            }
        }

        let pos = self.entity.pos.load();
        let world = self.entity.world.load();
        // Vanilla searches the cloud's box, which follows the synced, clamped radius.
        let reach = f64::from(radius.min(Self::MAX_RADIUS));
        let search_box = BoundingBox::new(
            Vector3::new(pos.x - reach, pos.y, pos.z - reach),
            Vector3::new(pos.x + reach, pos.y + Self::HEIGHT, pos.z + reach),
        );
        let targets = self.victim_candidates(&world, &search_box, &effects);

        let owner = self.owner.get(&world);
        for target in targets {
            let target_entity = target.get_entity();
            let Some(living) = target.get_living_entity() else {
                continue;
            };
            // `radiusOnUse` can shrink the cloud between victims.
            if !in_cloud(pos, target_entity.pos.load(), radius) {
                continue;
            }

            let delay = Self::lock(&self.reapplication_delay);
            self.victims().insert(target_entity.entity_id, age + delay);
            PotionContents::apply_effects_to(
                living,
                effects.clone(),
                Self::lock(&self.potion_duration_scale),
                PotionApplicationSource::AreaEffectCloud,
                Some(EffectSource {
                    direct: self,
                    owner: owner.as_deref(),
                }),
                Some(self),
            );

            let radius_on_use = Self::lock(&self.radius_on_use);
            if radius_on_use != 0.0 {
                radius += radius_on_use;
                if radius < Self::MINIMAL_RADIUS {
                    self.entity.remove();
                    return;
                }
                self.set_radius(radius);
            }

            let duration_on_use = Self::lock(&self.duration_on_use);
            let expired = {
                let mut duration = self
                    .duration
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if duration_on_use != 0 && *duration != INFINITE_DURATION {
                    *duration += duration_on_use;
                    *duration <= 0
                } else {
                    false
                }
            };
            if expired {
                self.entity.remove();
                return;
            }
        }
    }

    /// The living entities this pass may affect, after `AreaEffectCloudApplyEvent`.
    fn victim_candidates(
        &self,
        world: &Arc<World>,
        search_box: &BoundingBox,
        effects: &[EffectEntry],
    ) -> Vec<Arc<dyn EntityBase>> {
        let mut targets: Vec<_> = world
            .get_all_at_box(search_box)
            .into_iter()
            .filter(|target| {
                let target_entity = target.get_entity();
                !self.victims().contains_key(&target_entity.entity_id)
                    && *target_entity.entity_type != EntityType::ENDER_DRAGON
                    && is_affected_by_potions(target.as_ref())
                    && target.get_living_entity().is_some_and(|living| {
                        effects.iter().any(|&(effect_type, ..)| {
                            living.can_be_affected(&Effect::new(effect_type, 0, 0))
                        })
                    })
            })
            .collect();
        if targets.is_empty() {
            return targets;
        }
        if let Some(event) = world.plugin_event(|| {
            AreaEffectCloudApplyEvent::new(
                self.entity.entity_id,
                targets
                    .iter()
                    .map(|target| target.get_entity().entity_id)
                    .collect(),
            )
        }) {
            if event.cancelled {
                return Vec::new();
            }
            targets.retain(|target| {
                event
                    .affected_entities
                    .contains(&target.get_entity().entity_id)
            });
        }
        targets
    }

    /// Never held across `apply_effects_to`, whose plugin events may read the cooldowns.
    fn victims(&self) -> MutexGuard<'_, HashMap<i32, i32>> {
        self.reapplication_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_effects(effects: &Mutex<Vec<EffectEntry>>) -> Vec<EffectEntry> {
        effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Vanilla measures the cloud horizontally, at full strength out to its edge.
fn in_cloud(cloud: Vector3<f64>, target: Vector3<f64>, radius: f32) -> bool {
    let radius = f64::from(radius);
    cloud.squared_distance_to_vec_xz(target) <= radius * radius
}

impl EntityBase for AreaEffectCloudEntity {
    fn piston_push_reaction(&self) -> PistonBehavior {
        PistonBehavior::Ignore
    }
    fn do_water_splash_effect(&self, _caller: &dyn EntityBase) {}

    fn init_data_tracker(&self) {
        // Send initial radius and particle (color) so clients render correctly
        let radius = *self
            .radius
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // Compute particle color
        let stack = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let effects = self
            .effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let color = OPAQUE | PotionContents::color(&stack, &effects);

        let meta = if stack.item.id == pumpkin_data::item::Item::DRAGON_BREATH.id {
            ParticleMeta {
                particle_id: pumpkin_protocol::codec::var_int::VarInt(
                    pumpkin_data::particle::Particle::DragonBreath as i32,
                ),
                data: Box::new(1.0f32.to_be_bytes()),
            }
        } else {
            // Build raw particle option bytes for ENTITY_EFFECT
            let data_bytes = color.to_be_bytes();
            ParticleMeta {
                particle_id: pumpkin_protocol::codec::var_int::VarInt(
                    pumpkin_data::particle::Particle::EntityEffect as i32,
                ),
                data: Box::new(data_bytes),
            }
        };

        self.entity.set_synced_data(
            pumpkin_data::tracked_data::area_effect_cloud::PARTICLE,
            meta,
        );

        self.entity.set_synced_data(
            pumpkin_data::tracked_data::area_effect_cloud::RADIUS,
            radius,
        );

        // Initial waiting flag
        let wait_time = *self
            .wait_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let is_waiting = 0 < wait_time;
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::area_effect_cloud::WAITING,
            is_waiting,
        );
    }

    /// Vanilla `AreaEffectCloud.serverTick`.
    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
        let age = {
            let mut age = self
                .age
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *age += 1;
            *age
        };
        let wait_time = Self::lock(&self.wait_time);
        let duration = Self::lock(&self.duration);
        if duration != INFINITE_DURATION && age - wait_time >= duration {
            self.entity.remove();
            return;
        }

        // Only sent when it changes.
        let should_wait = age < wait_time;
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::area_effect_cloud::WAITING,
            should_wait,
        );
        if should_wait {
            return;
        }

        let mut radius = Self::lock(&self.radius);
        let radius_on_tick = Self::lock(&self.radius_on_tick);
        if radius_on_tick != 0.0 {
            radius += radius_on_tick;
            if radius < Self::MINIMAL_RADIUS {
                self.entity.remove();
                return;
            }
            self.set_radius(radius);
        }

        if age % Self::TIME_BETWEEN_APPLICATIONS == 0 {
            self.apply_to_victims(age, radius);
        }
    }

    /// Vanilla `AreaEffectCloud.addAdditionalSaveData`.
    // TODO: `custom_particle` is not saved yet.
    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("Age", Self::lock(&self.age));
        nbt.put_int("Duration", Self::lock(&self.duration));
        nbt.put_int("WaitTime", Self::lock(&self.wait_time));
        nbt.put_int("ReapplicationDelay", Self::lock(&self.reapplication_delay));
        nbt.put_int("DurationOnUse", Self::lock(&self.duration_on_use));
        nbt.put_float("RadiusOnUse", Self::lock(&self.radius_on_use));
        nbt.put_float("RadiusPerTick", Self::lock(&self.radius_on_tick));
        nbt.put_float("Radius", Self::lock(&self.radius));
        self.owner.write_nbt(nbt, "Owner");
        let scale = Self::lock(&self.potion_duration_scale);
        if scale != 1.0 {
            nbt.put_float("potion_duration_scale", scale);
        }
        let effects = Self::lock_effects(&self.effects);
        if !effects.is_empty() {
            let custom_effects = effects
                .into_iter()
                .map(
                    |(effect_type, duration, amplifier, ambient, show_particles, show_icon)| {
                        let mut effect_nbt = NbtCompound::new();
                        Effect {
                            effect_type,
                            duration,
                            amplifier,
                            ambient,
                            show_particles,
                            show_icon,
                            blend: false,
                        }
                        .write_nbt(&mut effect_nbt);
                        NbtTag::Compound(effect_nbt)
                    },
                )
                .collect();
            let mut potion_contents = NbtCompound::new();
            potion_contents.put_list("custom_effects", custom_effects);
            nbt.put("potion_contents", NbtTag::Compound(potion_contents));
        }
    }

    /// Vanilla `AreaEffectCloud.readAdditionalSaveData`.
    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        Self::store(&self.age, nbt.get_int("Age").unwrap_or(0));
        // Vanilla's default is infinite, but Pumpkin saved clouds without their state
        // before: such a cloud gets a lingering potion's lifetime instead of staying forever.
        Self::store(
            &self.duration,
            nbt.get_int("Duration").unwrap_or(LINGERING_DURATION),
        );
        Self::store(
            &self.wait_time,
            nbt.get_int("WaitTime").unwrap_or(Self::DEFAULT_WAIT_TIME),
        );
        Self::store(
            &self.reapplication_delay,
            nbt.get_int("ReapplicationDelay")
                .unwrap_or(Self::DEFAULT_REAPPLICATION_DELAY),
        );
        Self::store(
            &self.duration_on_use,
            nbt.get_int("DurationOnUse").unwrap_or(0),
        );
        Self::store(
            &self.radius_on_use,
            nbt.get_float("RadiusOnUse").unwrap_or(0.0),
        );
        Self::store(
            &self.radius_on_tick,
            nbt.get_float("RadiusPerTick").unwrap_or(0.0),
        );
        self.set_radius(nbt.get_float("Radius").unwrap_or(Self::DEFAULT_RADIUS));
        self.owner.read_nbt(nbt, "Owner");
        Self::store(
            &self.potion_duration_scale,
            nbt.get_float("potion_duration_scale").unwrap_or(1.0),
        );
        let contents = nbt.get_compound("potion_contents");
        let mut effects = PotionContents::base_potion_effects(
            nbt.get("potion_contents")
                .and_then(PotionContentsImpl::read_data)
                .and_then(|contents| contents.potion_id),
        );
        let custom = contents
            .and_then(|contents| contents.get_list("custom_effects"))
            .unwrap_or_default()
            .iter()
            .filter_map(|tag| match tag {
                NbtTag::Compound(effect_nbt) => Effect::create_from_nbt(&mut effect_nbt.clone()),
                _ => None,
            })
            .map(|effect| {
                (
                    effect.effect_type,
                    effect.duration,
                    effect.amplifier,
                    effect.ambient,
                    effect.show_particles,
                    effect.show_icon,
                )
            });
        effects.extend(custom);
        Self::store(&self.effects, effects);
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::in_cloud;
    use crate::entity::ai::test_support;
    use pumpkin_util::math::vector3::Vector3;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn saved_clouds_keep_their_state_and_old_ones_expire()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{AreaEffectCloudEntity, LINGERING_DURATION};
        use crate::entity::{Entity, EntityBase, NBTStorage};
        use pumpkin_data::dimension::Dimension;
        use pumpkin_data::effect::StatusEffect;
        use pumpkin_data::entity::EntityType;
        use pumpkin_data::potion::Effect;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_nbt::tag::NbtTag;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let new_cloud = || {
            AreaEffectCloudEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::AREA_EFFECT_CLOUD,
            ))
        };
        let fields = |cloud: &std::sync::Arc<dyn EntityBase>| {
            cloud
                .cast_any()
                .downcast_ref::<AreaEffectCloudEntity>()
                .map(|cloud| {
                    (
                        AreaEffectCloudEntity::lock(&cloud.duration),
                        AreaEffectCloudEntity::lock(&cloud.age),
                        AreaEffectCloudEntity::lock(&cloud.radius_on_tick),
                        AreaEffectCloudEntity::lock_effects(&cloud.effects),
                        AreaEffectCloudEntity::lock(&cloud.potion_duration_scale),
                    )
                })
        };

        let original = new_cloud();
        if let Some(cloud) = original.cast_any().downcast_ref::<AreaEffectCloudEntity>() {
            AreaEffectCloudEntity::store(&cloud.duration, 300);
            AreaEffectCloudEntity::store(&cloud.age, 42);
            AreaEffectCloudEntity::store(&cloud.radius_on_tick, -0.01);
            AreaEffectCloudEntity::store(&cloud.potion_duration_scale, 0.25);
            AreaEffectCloudEntity::store(
                &cloud.effects,
                vec![(&StatusEffect::POISON, 200, 1, false, true, true)],
            );
        }
        let mut saved = NbtCompound::new();
        original.write_custom_nbt(&mut saved);

        let restored = new_cloud();
        restored.read_custom_nbt(&saved);
        let (duration, age, radius_on_tick, effects, scale) =
            fields(&restored).ok_or("not a cloud")?;
        assert_eq!((duration, age), (300, 42));
        assert_eq!(scale.to_bits(), 0.25f32.to_bits());
        assert_eq!(radius_on_tick.to_bits(), (-0.01f32).to_bits());
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].0.id, StatusEffect::POISON.id);
        assert_eq!((effects[0].1, effects[0].2), (200, 1));

        // Saved before clouds kept their state: finite, not infinite.
        let legacy = new_cloud();
        legacy.read_custom_nbt(&NbtCompound::new());
        let (duration, ..) = fields(&legacy).ok_or("not a cloud")?;
        assert_eq!(duration, LINGERING_DURATION);

        // Vanilla and `/summon` store a base potion next to the custom effects.
        let mut contents = NbtCompound::new();
        contents.put_string("potion", "minecraft:swiftness".to_string());
        let mut poison = NbtCompound::new();
        Effect::new(&StatusEffect::POISON, 200, 1).write_nbt(&mut poison);
        contents.put_list("custom_effects", vec![NbtTag::Compound(poison)]);
        let mut summoned = NbtCompound::new();
        summoned.put("potion_contents", NbtTag::Compound(contents));
        let base = new_cloud();
        base.read_custom_nbt(&summoned);
        let (.., effects, _) = fields(&base).ok_or("not a cloud")?;
        let ids: Vec<_> = effects.iter().map(|effect| effect.0.id).collect();
        assert_eq!(ids, [StatusEffect::SPEED.id, StatusEffect::POISON.id]);
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn cloud_reach_is_horizontal_without_falloff() {
        let cloud = Vector3::new(0.0, 64.0, 0.0);
        // Height does not count.
        assert!(in_cloud(cloud, Vector3::new(2.9, 70.0, 0.0), 3.0));
        assert!(in_cloud(cloud, Vector3::new(0.0, 64.0, 3.0), 3.0));
        assert!(!in_cloud(cloud, Vector3::new(2.2, 64.0, 2.2), 3.0));
    }
}
