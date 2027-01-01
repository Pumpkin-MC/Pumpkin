use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::{
    block_state::PistonBehavior,
    data_component_impl::{DataComponentImpl, PotionContentsImpl, StatusEffectInstance},
    effect::StatusEffect,
    item::Item,
    item_stack::ItemStack,
    particle::Particle,
    potion::Potion,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList;

use crate::{
    entity::{Entity, EntityBase, projectile::owner::EntityReference},
    item::potion::{PotionApplicationSource, PotionContents},
    plugin::api::events::entity::AreaEffectCloudApplyEvent,
    server::Server,
};

type EffectEntry = (&'static StatusEffect, i32, u8, bool, bool, bool);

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

/// A lingering potion or dragon breath cloud.
pub struct AreaEffectCloudEntity {
    pub entity: Entity,
    /// Stored potion item stack (may be empty) to read effects from.
    pub item_stack: Mutex<ItemStack>,
    /// Active potion effects as tuples: (`StatusEffect`, `duration_ticks`, `amplifier`, `ambient`, `show_particles`, `show_icon`)
    pub effects: Mutex<Vec<EffectEntry>>,
    pub radius: Mutex<f32>,
    pub duration: Mutex<i32>,
    pub age: Mutex<i32>,
    /// ticks between reapplications to the same entity
    pub reapplication_delay: Mutex<i32>,
    /// map of `entity_id` -> ticks remaining until that entity can be affected again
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
    potion_duration_scale: AtomicCell<f32>,
    particle_power: AtomicCell<f32>,
}

impl AreaEffectCloudEntity {
    fn effect_color(effects: &[EffectEntry]) -> i32 {
        let mut rgb = [0i64; 3];
        let mut total = 0i64;
        for &(effect, _, amplifier, _, visible, _) in effects {
            if visible {
                let weight = i64::from(amplifier) + 1;
                for (sum, shift) in rgb.iter_mut().zip([16, 8, 0]) {
                    *sum += weight * i64::from((effect.color >> shift) & 0xff);
                }
                total += weight;
            }
        }
        if total == 0 {
            return 0x385dc6;
        }
        let [r, g, b] = rgb.map(|value| (value / total) as i32);
        (r << 16) | (g << 8) | b
    }

    pub const DRAGON_BREATH_RADIUS: f32 = 3.0;
    pub const DRAGON_BREATH_END_RADIUS: f32 = 7.0;
    pub const DRAGON_BREATH_DURATION: i32 = 600;
    const MAX_RADIUS: f32 = 32.0;
    const MINIMAL_RADIUS: f32 = 0.5;

    const DEFAULT_WAIT_TIME: i32 = 20;
    const DEFAULT_REAPPLICATION_DELAY: i32 = 20;
    const DEFAULT_RADIUS: f32 = 3.0;
    const INFINITE_DURATION: i32 = -1;
    const LINGERING_DURATION_SCALE: f32 = 0.25;

    fn base(entity: Entity) -> Self {
        entity.no_physics.store(true, Ordering::Relaxed);
        Self {
            entity,
            item_stack: Mutex::new(ItemStack::new(0, &Item::GLASS_BOTTLE)),
            effects: Mutex::default(),
            radius: Mutex::new(Self::DEFAULT_RADIUS),
            duration: Mutex::new(Self::INFINITE_DURATION),
            age: Mutex::default(),
            reapplication_delay: Mutex::new(Self::DEFAULT_REAPPLICATION_DELAY),
            reapplication_map: Mutex::default(),
            radius_on_tick: Mutex::default(),
            radius_on_use: Mutex::default(),
            duration_on_use: Mutex::default(),
            wait_time: Mutex::new(Self::DEFAULT_WAIT_TIME),
            potion_duration_scale: AtomicCell::new(1.0),
            particle_power: AtomicCell::new(1.0),
            owner: EntityReference::none(),
        }
    }

    #[allow(clippy::new_ret_no_self)]
    pub fn new(entity: Entity) -> Arc<dyn EntityBase> {
        Arc::new(Self::base(entity))
    }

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
        Arc::new(Self {
            item_stack: Mutex::new(item_stack),
            effects: Mutex::new(effects_in),
            radius: Mutex::new(radius_in),
            duration: Mutex::new(duration_in),
            reapplication_delay: Mutex::new(reapplication_delay_in),
            radius_on_tick: Mutex::new(-radius_in / (duration_in as f32).max(1.0)),
            radius_on_use: Mutex::new(radius_on_use_in),
            duration_on_use: Mutex::new(duration_on_use_in),
            wait_time: Mutex::new(wait_time_in),
            potion_duration_scale: AtomicCell::new(Self::LINGERING_DURATION_SCALE),
            ..Self::base(entity)
        })
    }

    /// Creates a Dragon's Breath cloud matching `DragonFireball.onHit`:
    /// radius grows from `3.0` to `7.0` over `600` ticks and applies Instant Damage II.
    pub fn create_dragon_breath(entity: Entity, owner: Option<&Entity>) -> Arc<dyn EntityBase> {
        let radius_per_tick = (Self::DRAGON_BREATH_END_RADIUS - Self::DRAGON_BREATH_RADIUS)
            / Self::DRAGON_BREATH_DURATION as f32;
        Self::dragon_cloud(
            entity,
            owner,
            Self::DRAGON_BREATH_DURATION,
            Self::DRAGON_BREATH_RADIUS,
            radius_per_tick,
            (1, 1),
        )
    }

    pub(crate) fn create_dragon_flame(
        entity: Entity,
        owner: &Entity,
        duration: i32,
        radius: f32,
    ) -> Arc<dyn EntityBase> {
        Self::dragon_cloud(entity, Some(owner), duration, radius, 0.0, (0, 0))
    }

    fn dragon_cloud(
        entity: Entity,
        owner: Option<&Entity>,
        duration: i32,
        radius: f32,
        radius_per_tick: f32,
        (effect_duration, amplifier): (i32, u8),
    ) -> Arc<dyn EntityBase> {
        Arc::new(Self {
            item_stack: Mutex::new(ItemStack::new(0, &Item::DRAGON_BREATH)),
            effects: Mutex::new(vec![(
                &StatusEffect::INSTANT_DAMAGE,
                effect_duration,
                amplifier,
                false,
                true,
                true,
            )]),
            radius: Mutex::new(radius),
            duration: Mutex::new(duration),
            radius_on_tick: Mutex::new(radius_per_tick),
            potion_duration_scale: AtomicCell::new(Self::LINGERING_DURATION_SCALE),
            owner: EntityReference::new(owner),
            ..Self::base(entity)
        })
    }

    pub(crate) fn shrink_for_bottle(&self) {
        self.adjust_radius(-Self::MINIMAL_RADIUS);
    }

    fn adjust_radius(&self, delta: f32) -> f32 {
        let mut radius = self.radius.lock().unwrap_or_else(PoisonError::into_inner);
        *radius = (*radius + delta).clamp(0.0, Self::MAX_RADIUS);
        self.sync_radius(radius)
    }

    fn sync_radius(&self, radius: MutexGuard<'_, f32>) -> f32 {
        let value = *radius;
        let mut dimensions = Entity::type_dimensions(self.entity.entity_type);
        dimensions.width = value * 2.0;
        let resized = self.entity.entity_dimension.load().width != dimensions.width;
        let mut metadata = SyncedActorDataList::new();
        if resized {
            self.entity.default_dimensions.store(Some(dimensions));
            self.entity.refresh_dimensions_into(&mut metadata, false);
        }
        self.entity
            .set_synced_data(pumpkin_data::tracked_data::area_effect_cloud::RADIUS, value);
        // Bedrock packet observers can re-enter bottle collection.
        drop(radius);
        if resized && self.entity.default_dimensions.load() == Some(dimensions) {
            self.entity.send_bedrock_actor_data(&metadata);
        }
        value
    }
}

impl EntityBase for AreaEffectCloudEntity {
    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        for (name, value) in [
            ("Age", &self.age),
            ("Duration", &self.duration),
            ("WaitTime", &self.wait_time),
            ("ReapplicationDelay", &self.reapplication_delay),
            ("DurationOnUse", &self.duration_on_use),
        ] {
            nbt.put_int(name, *value.lock().unwrap_or_else(PoisonError::into_inner));
        }
        for (name, value) in [
            ("RadiusOnUse", &self.radius_on_use),
            ("RadiusPerTick", &self.radius_on_tick),
            ("Radius", &self.radius),
        ] {
            nbt.put_float(name, *value.lock().unwrap_or_else(PoisonError::into_inner));
        }
        self.owner.write_nbt(nbt, "Owner");
        let scale = self.potion_duration_scale.load();
        if scale != 1.0 {
            nbt.put_float("potion_duration_scale", scale);
        }

        let stack = self
            .item_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if stack.item.id == Item::DRAGON_BREATH.id {
            let mut particle = NbtCompound::new();
            particle.put_string(
                "type",
                format!("minecraft:{}", Particle::DragonBreath.to_name()),
            );
            particle.put_float("power", self.particle_power.load());
            nbt.put_compound("custom_particle", particle);
        }
        let contents = stack
            .get_data_component::<PotionContentsImpl>()
            .cloned()
            .unwrap_or_else(|| {
                let effects = self.effects.lock().unwrap_or_else(PoisonError::into_inner);
                PotionContentsImpl {
                    potion_id: None,
                    custom_color: None,
                    custom_effects: effects
                        .iter()
                        .map(
                            |&(effect, duration, amplifier, ambient, show_particles, show_icon)| {
                                StatusEffectInstance {
                                    effect_id: effect.minecraft_name.into(),
                                    duration,
                                    amplifier: i32::from(amplifier),
                                    ambient,
                                    show_particles,
                                    show_icon,
                                }
                            },
                        )
                        .collect(),
                    custom_name: None,
                }
            });
        if let NbtTag::Compound(mut potion) = contents.write_data() {
            if let Some(base) = contents
                .potion_id
                .and_then(|id| u8::try_from(id).ok())
                .and_then(Potion::from_id)
            {
                potion.put_string("potion", format!("minecraft:{}", base.name));
            }
            if !potion.is_empty() {
                nbt.put_compound("potion_contents", potion);
            }
        }
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        for (name, value, default) in [
            ("Age", &self.age, 0),
            ("Duration", &self.duration, Self::INFINITE_DURATION),
            ("WaitTime", &self.wait_time, Self::DEFAULT_WAIT_TIME),
            (
                "ReapplicationDelay",
                &self.reapplication_delay,
                Self::DEFAULT_REAPPLICATION_DELAY,
            ),
            ("DurationOnUse", &self.duration_on_use, 0),
        ] {
            *value.lock().unwrap_or_else(PoisonError::into_inner) =
                nbt.get_numeric_int(name).unwrap_or(default);
        }
        for (name, value) in [
            ("RadiusOnUse", &self.radius_on_use),
            ("RadiusPerTick", &self.radius_on_tick),
        ] {
            *value.lock().unwrap_or_else(PoisonError::into_inner) = nbt
                .get_numeric_float(name)
                .filter(|v| v.is_finite())
                .unwrap_or_default();
        }
        let radius = nbt
            .get_numeric_float("Radius")
            .filter(|r| r.is_finite())
            .unwrap_or(Self::DEFAULT_RADIUS)
            .clamp(0.0, Self::MAX_RADIUS);
        *self.radius.lock().unwrap_or_else(PoisonError::into_inner) = radius;
        self.owner.set_uuid(nbt.get_uuid("Owner"));
        self.potion_duration_scale.store(
            nbt.get_numeric_float("potion_duration_scale")
                .filter(|v| v.is_finite())
                .unwrap_or(1.0),
        );
        let dragon = nbt.get_compound("custom_particle").filter(|particle| {
            particle.get_string("type").is_some_and(|name| {
                name.strip_prefix("minecraft:").unwrap_or(name) == Particle::DragonBreath.to_name()
            })
        });
        self.particle_power.store(
            dragon
                .and_then(|p| p.get_numeric_float("power"))
                .filter(|v| v.is_finite())
                .unwrap_or(1.0),
        );
        let mut stack = ItemStack::new(
            1,
            if dragon.is_some() {
                &Item::DRAGON_BREATH
            } else {
                &Item::GLASS_BOTTLE
            },
        );
        if let Some(contents) = nbt
            .get("potion_contents")
            .and_then(PotionContentsImpl::read_data)
        {
            stack.set_data_component(contents);
        }
        *self.effects.lock().unwrap_or_else(PoisonError::into_inner) =
            PotionContents::read_potion_effects(&stack);
        *self
            .item_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = stack;
        self.init_data_tracker();
    }

    fn piston_push_reaction(&self) -> PistonBehavior {
        PistonBehavior::Ignore
    }
    fn do_water_splash_effect(&self, _caller: &dyn EntityBase) {}

    fn init_data_tracker(&self) {
        // Compute particle color
        let stack = self
            .item_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let effects = self
            .effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        let color = stack
            .get_data_component::<PotionContentsImpl>()
            .and_then(|pc| pc.custom_color)
            .unwrap_or_else(|| Self::effect_color(&effects))
            | (0xFFi32 << 24);

        let meta = if stack.item.id == Item::DRAGON_BREATH.id {
            ParticleMeta {
                particle_id: pumpkin_protocol::codec::var_int::VarInt(
                    Particle::DragonBreath as i32,
                ),
                data: Box::new(self.particle_power.load().to_be_bytes()),
            }
        } else {
            // Build raw particle option bytes for ENTITY_EFFECT
            let data_bytes = color.to_be_bytes();
            ParticleMeta {
                particle_id: pumpkin_protocol::codec::var_int::VarInt(
                    Particle::EntityEffect as i32,
                ),
                data: Box::new(data_bytes),
            }
        };

        self.entity.set_synced_data(
            pumpkin_data::tracked_data::area_effect_cloud::PARTICLE,
            meta,
        );

        self.sync_radius(self.radius.lock().unwrap_or_else(PoisonError::into_inner));

        // Initial waiting flag
        let wait_time = *self
            .wait_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let is_waiting = *self.age.lock().unwrap_or_else(PoisonError::into_inner) < wait_time;
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::area_effect_cloud::WAITING,
            is_waiting,
        );
    }

    #[allow(clippy::too_many_lines)]
    #[allow(clippy::semicolon_outside_block)]
    fn tick(&self, _caller: &dyn EntityBase, server: &Server) {
        let wait_time = *self
            .wait_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let age = {
            let mut age = self.age.lock().unwrap_or_else(PoisonError::into_inner);
            *age = age.wrapping_add(1);
            *age
        };
        let duration = *self.duration.lock().unwrap_or_else(PoisonError::into_inner);
        if duration != Self::INFINITE_DURATION && age.wrapping_sub(wait_time) >= duration {
            self.entity.remove();
            return;
        }

        // When the waiting period ends, notify clients so they render full particles
        if age == wait_time && wait_time > 0 {
            self.entity.set_synced_data(
                pumpkin_data::tracked_data::area_effect_cloud::WAITING,
                false,
            );
        }

        if age < wait_time {
            // Respect waiting/grace period
            return;
        }

        let delta = *self
            .radius_on_tick
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if delta != 0.0 && self.adjust_radius(delta) < Self::MINIMAL_RADIUS {
            self.entity.remove();
            return;
        }

        // Tick down reapplication map
        {
            let mut map = self
                .reapplication_map
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            map.retain(|_, v| {
                *v = v.saturating_sub(1);
                *v > 0
            });
        }

        if age % 5 != 0 {
            return;
        }
        let effects = self
            .effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if effects.is_empty() {
            return;
        }
        let pos = self.entity.pos.load();
        let r = *self.radius.lock().unwrap_or_else(PoisonError::into_inner) as f64;
        let world = self.entity.world.load();
        let mut candidates = world.get_all_at_box(&self.entity.bounding_box.load());

        {
            let victims = self
                .reapplication_map
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            candidates.retain(|candidate| {
                let Some(living) = candidate.get_living_entity() else {
                    return false;
                };
                let target = living.entity.pos.load();
                let dx = target.x - pos.x;
                let dz = target.z - pos.z;
                dx * dx + dz * dz <= r * r
                    && !victims.contains_key(&living.entity.entity_id)
                    && living.is_alive()
                    && !candidate.is_spectator()
                    && living.entity.entity_type != &pumpkin_data::entity::EntityType::ARMOR_STAND
                    && effects
                        .iter()
                        .any(|effect| living.can_be_affected(effect.0))
            });
        }
        if !candidates.is_empty()
            && server
                .plugin_manager
                .has_handlers::<AreaEffectCloudApplyEvent>()
            && let Some(server) = world.server.upgrade()
        {
            let ids = candidates
                .iter()
                .map(|e| e.get_entity().entity_id)
                .collect();
            let event = server.plugin_manager.fire_blocking(
                &server,
                AreaEffectCloudApplyEvent::new(self.entity.entity_id, ids),
            );
            if event.cancelled {
                return;
            }
            candidates.retain(|e| event.affected_entities.contains(&e.get_entity().entity_id));
        }

        for candidate in candidates {
            let Some(living) = candidate
                .get_living_entity()
                .filter(|living| living.is_alive())
            else {
                continue;
            };
            let ent_id = living.entity.entity_id;
            // Earlier contacts can shrink the radius before the next victim.
            let radius = f64::from(*self.radius.lock().unwrap_or_else(PoisonError::into_inner));
            let target = living.entity.pos.load();
            let dx = target.x - pos.x;
            let dz = target.z - pos.z;
            if dx * dx + dz * dz > radius * radius {
                continue;
            }

            // AreaEffectCloud applies a fixed potency throughout the disk, unlike splash potions.
            let owner = self.owner.get(&world);
            PotionContents::apply_effects_to(
                living,
                effects.clone(),
                self.potion_duration_scale.load(),
                PotionApplicationSource::AreaEffectCloud,
                Some(crate::entity::living::EffectSource {
                    direct: self,
                    owner: owner.as_deref(),
                }),
                Some(self),
            );

            // Set reapplication delay for this entity
            let delay = *self
                .reapplication_delay
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.reapplication_map
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(ent_id, delay);

            // Apply radius-on-use (shrink)
            let radius_on_use = *self
                .radius_on_use
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if radius_on_use != 0.0 && self.adjust_radius(radius_on_use) < Self::MINIMAL_RADIUS {
                self.entity.remove();
                return;
            }

            // Apply duration-on-use (shorten lifespan)
            let duration_on_use = *self
                .duration_on_use
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if duration_on_use != 0 {
                let mut duration_lock =
                    self.duration.lock().unwrap_or_else(PoisonError::into_inner);
                if *duration_lock != Self::INFINITE_DURATION {
                    *duration_lock = duration_lock.wrapping_add(duration_on_use);
                    if *duration_lock <= 0 {
                        drop(duration_lock);
                        self.entity.remove();
                        return;
                    }
                }
            }
        }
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
    use super::{AreaEffectCloudEntity, EntityBase};
    use crate::entity::{Entity, ai::test_support};
    use pumpkin_data::{
        data_component_impl::{DataComponentImpl, PotionContentsImpl, StatusEffectInstance},
        effect::StatusEffect,
        entity::EntityType,
    };
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::vector3::Vector3;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn nbt_round_trip_preserves_potion_contents_and_effects() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let entity = AreaEffectCloudEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::AREA_EFFECT_CLOUD,
        ));
        let cloud = entity
            .cast_any()
            .downcast_ref::<AreaEffectCloudEntity>()
            .ok_or("area effect cloud entity has wrong type")?;

        let mut nbt = NbtCompound::new();
        nbt.put(
            "potion_contents",
            PotionContentsImpl {
                potion_id: None,
                custom_color: Some(0x123456),
                custom_effects: vec![StatusEffectInstance {
                    effect_id: "minecraft:speed".into(),
                    duration: 120,
                    amplifier: 2,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                }],
                custom_name: None,
            }
            .write_data(),
        );

        cloud.read_custom_nbt(&nbt);

        assert_eq!(
            *cloud
                .effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![(&StatusEffect::SPEED, 120, 2, false, true, true)]
        );
        let mut saved = NbtCompound::new();
        cloud.write_custom_nbt(&mut saved);
        let contents = saved
            .get_compound("potion_contents")
            .ok_or("missing potion_contents")?;
        assert_eq!(contents.get_int("custom_color"), Some(0x123456));
        world.level.shutdown().await;
        Ok(())
    }
}
