//! The server's own players and creatures, as a mod's compiled creatures see them: vanilla's
//! `Entity`, `LivingEntity` and `Player` members over Pumpkin's entities. The module's own
//! entities never come here: their members are compiled (`living`).

use super::{MODULE, Object, add, argument, items, living, texts, values};
use pumpkin_core::entity::{EntityBase, living::LivingEntity, player::Player};
use pumpkin_data::{HorizontalFacingExt, attributes::Attributes, data_component_impl::EquipmentSlot, effect::StatusEffect, fluid::Fluid, sound::SoundCategory};
use pumpkin_hybrid_compat::aot::general_runtime::{read_array, string};
use pumpkin_util::{Hand, math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3}};
use std::cell::RefCell;
use std::rc::Rc;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError, atomic::Ordering::Relaxed};

fn double(word: i64) -> f64 {
    f64::from_bits(word as u64)
}

fn float(word: i64) -> f32 {
    f32::from_bits(word as u32)
}

fn bits(value: f64) -> i64 {
    value.to_bits() as i64
}

fn single(value: f32) -> i64 {
    value.to_bits().into()
}

fn vec3(at: Vector3<f64>) -> i64 {
    values::vec3(at.x, at.y, at.z)
}

/// Vanilla's `calculateViewVector`.
fn view(pitch: f32, yaw: f32) -> i64 {
    let (pitch, yaw) = (f64::from(pitch).to_radians(), -f64::from(yaw).to_radians());
    values::vec3(yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos())
}

/// The point of some arguments: a `Vec3`, a `BlockPos`, an entity or three numbers.
pub(super) fn point(arguments: &[i64]) -> Option<Vector3<f64>> {
    if arguments.len() >= 3 {
        return Some(Vector3::new(double(arguments[0]), double(arguments[1]), double(arguments[2])));
    }
    match argument(*arguments.first()?)? {
        Object::Vec3(x, y, z) => Some(Vector3::new(x, y, z)),
        Object::Pos(x, y, z) => Some(BlockPos::new(x, y, z).to_centered_f64()),
        entity => Some(living::base(&entity)?.get_entity().pos.load()),
    }
}

/// An effect by its `MobEffects` field, whose 1.21.1 names differ from the ids.
fn effect(word: i64) -> Option<&'static StatusEffect> {
    if let Some(found) = super::effects::engine(word) {
        return Some(found);
    }
    let name = match argument(word)? {
        Object::ServerConstant(_, field) | Object::EffectInstance(field, ..) => field.to_ascii_lowercase(),
        _ => return None,
    };
    StatusEffect::from_name(match name.as_str() {
        "movement_speed" => "speed",
        "movement_slowdown" => "slowness",
        "dig_speed" => "haste",
        "dig_slowdown" => "mining_fatigue",
        "damage_boost" => "strength",
        "heal" => "instant_health",
        "harm" => "instant_damage",
        "jump" => "jump_boost",
        "confusion" => "nausea",
        "damage_resistance" => "resistance",
        name => name,
    })
}

/// An attribute by its id, which 1.21.1 prefixed (`generic.movement_speed`).
pub(super) fn attribute(word: i64) -> Option<&'static Attributes> {
    let Some(Object::Attribute(key)) = argument(word) else { return None };
    let key = key.strip_prefix("minecraft:").unwrap_or(&key);
    let key = key.rsplit('.').next().unwrap_or(key);
    Attributes::ALL.iter().find(|known| known.name.strip_prefix("minecraft:").unwrap_or(known.name) == key)
}

fn fluid(word: i64) -> Option<&'static Fluid> {
    match argument(word)? {
        Object::Tag(_, tag) if tag.ends_with("water") => Some(&Fluid::WATER),
        Object::Tag(_, tag) if tag.ends_with("lava") => Some(&Fluid::LAVA),
        _ => None,
    }
}

fn entity_word(entity: Option<Arc<dyn EntityBase>>) -> i64 {
    entity.map_or(0, |entity| living::word(entity.as_ref()))
}

/// A `java.util.UUID` of the module.
pub(super) fn uuid(id: uuid::Uuid) -> Option<i64> {
    let (most, least) = id.as_u64_pair();
    MODULE.get()?.make("java/util/UUID", &[("mostSigBits", most as i64), ("leastSigBits", least as i64)])
}

/// Vanilla's `hurt(source, amount)`, by one of the module's damage sources.
fn hurt(hurt: &Arc<dyn EntityBase>, source: i64, amount: f32) -> Option<bool> {
    let parts = read_array(values::helper("damage", "(Ljava/lang/Object;)[Ljava/lang/Object;", &[source])?)?;
    let [kind, direct, by] = parts[..] else { return None };
    let Some(Object::DamageHolder(key)) = argument(kind) else { return None };
    let kind = pumpkin_data::damage::DamageType::from_name(key.strip_prefix("minecraft:").unwrap_or(&key))
        // A mod's type, which Pumpkin has none of, hurts as a creature's hit.
        .unwrap_or(pumpkin_data::damage::DamageType::MOB_ATTACK);
    let entity = |word: i64| argument(word).and_then(|entity| living::base(&entity));
    let (direct, by) = (entity(direct), entity(by));
    let at = direct.as_ref().map(|entity| entity.get_entity().pos.load());
    Some(hurt.damage_with_context(hurt.as_ref(), amount, kind, at, direct.as_deref(), by.as_deref()))
}

pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    match this? {
        Object::PlayerPart(part, player) => return Some(Some(player_part(part, player, name, arguments)?)),
        Object::EntityType(kind) => return entity_type(kind, name, arguments),
        Object::Player(player) => {
            if let Some(answer) = of_mixin(player, (class, name, descriptor), arguments) {
                return Some(Some(answer));
            }
            if let Some(answer) = of_player(player, name, descriptor, arguments) {
                return Some(answer);
            }
        }
        Object::Entity(_) => {}
        // A creature forgets a player that left once it sees it gone.
        Object::Left(id, number) => {
            return Some(Some(match name {
                "instanceof" => i64::from(matches!(class, "Entity" | "LivingEntity" | "Player" | "ServerPlayer")),
                "isAlive" => 0,
                "isRemoved" | "isDeadOrDying" => 1,
                // A vehicle tells the rider it lost where it is now; nobody hears it.
                "get.connection" => add(Object::Left(*id, *number)),
                "getX" | "getY" | "getZ" | "getYRot" | "getXRot" | "teleport" => 0,
                "canBeSeenByAnyone" | "canBeSeenAsEnemy" => 0,
                // Out of every range, so what looks at it stops.
                "distanceToSqr" => bits(f64::MAX),
                "getUUID" => return Some(uuid(*id)),
                "getId" | "get.id" => (*number).into(),
                "getType" => add(Object::EntityType(&pumpkin_data::entity::EntityType::PLAYER)),
                _ => return None,
            }));
        }
        _ => return None,
    }
    if name == "instanceof" && class == "Boat" {
        let kind = living::base(this?)?.get_entity().entity_type.resource_name;
        return Some(Some((kind.ends_with("boat") || kind.ends_with("raft")).into()));
    }
    if name == "instanceof" && class == "Animal" {
        return Some(Some(living::base(this?)?.get_mob().is_some_and(|mob| mob.as_animal().is_some()).into()));
    }
    if name == "instanceof" || class == "UUID" {
        return None;
    }
    let body = living::base(this?)?;
    if let Some(item) = body.get_item_entity() {
        let delay = match name {
            "getItem" => return Some(Some(add(Object::Stack(std::rc::Rc::new(std::cell::RefCell::new(item.item_stack())))))),
            "setThrower" => {
                item.set_thrower(living::base(&argument(arguments[0])?)?.get_entity().entity_uuid);
                return Some(Some(0));
            }
            "setDefaultPickUpDelay" => Some(pumpkin_core::entity::item::ItemEntity::DEFAULT_PICKUP_DELAY),
            "setNoPickUpDelay" => Some(0),
            // shortcut: 12 seconds instead of never, and it does not vanish a tick later;
            // Cobblemon never puts it in the world.
            "makeFakeItem" => Some(u8::MAX),
            "setPickUpDelay" => Some((arguments[0] as i32).clamp(0, 255) as u8),
            _ => None,
        };
        if let Some(delay) = delay {
            item.set_pickup_delay(delay);
            return Some(Some(0));
        }
    }
    if let Some(answer) = body.get_living_entity().and_then(|alive| super::effects::serve(alive, name, arguments)) {
        return Some(answer);
    }
    if let Some(alive) = body.get_living_entity()
        && let Some(answer) = of_living(&body, alive, name, arguments)
    {
        return Some(answer);
    }
    of_entity(&body, name, descriptor, arguments)
}

fn of_entity(body: &Arc<dyn EntityBase>, name: &str, descriptor: &str, arguments: &[i64]) -> Option<Option<i64>> {
    let entity = body.get_entity();
    let other = || arguments.first().and_then(|&word| argument(word)).and_then(|entity| living::base(&entity));
    let at = entity.pos.load();
    let from = |to: Vector3<f64>| (at.x - to.x).powi(2) + (at.y - to.y).powi(2) + (at.z - to.z).powi(2);
    Some(Some(match name {
        "getUUID" => return Some(uuid(entity.entity_uuid)),
        "getId" | "get.id" => entity.entity_id.into(),
        "position" => vec3(at),
        "getX" if arguments.is_empty() => bits(at.x),
        "getY" if arguments.is_empty() => bits(at.y),
        "getZ" if arguments.is_empty() => bits(at.z),
        "getX" | "getZ" => {
            let width = f64::from(entity.entity_dimension.load().width) * double(arguments[0]);
            bits(if name == "getX" { at.x + width } else { at.z + width })
        }
        "getY" => bits(f64::from(entity.entity_dimension.load().height).mul_add(double(arguments[0]), at.y)),
        "get.xo" | "get.xOld" => bits(entity.last_pos.load().x),
        "get.yo" | "get.yOld" => bits(entity.last_pos.load().y),
        "get.zo" | "get.zOld" => bits(entity.last_pos.load().z),
        "blockPosition" => {
            let at = entity.block_pos.load().0;
            add(Object::Pos(at.x, at.y, at.z))
        }
        "chunkPosition" => {
            let at = entity.chunk_pos.load();
            add(Object::ChunkPos(at.x, at.y))
        }
        "getOnPos" if arguments.is_empty() => {
            let at = entity.get_on_pos().0;
            add(Object::Pos(at.x, at.y, at.z))
        }
        "level" | "serverLevel" | "getCommandSenderWorld" => add(Object::World(entity.world.load_full())),
        "getYRot" | "getViewYRot" | "get.yRotO" => single(entity.yaw.load()),
        "getXRot" | "getViewXRot" | "get.xRotO" => single(entity.pitch.load()),
        "getYHeadRot" | "get.yHeadRot" | "get.yHeadRotO" => single(entity.head_yaw.load()),
        "get.yBodyRot" | "get.yBodyRotO" | "getVisualRotationYInDegrees" => single(entity.body_yaw.load()),
        "setYRot" => {
            entity.yaw.store(float(arguments[0]));
            0
        }
        "setYHeadRot" => {
            entity.head_yaw.store(float(arguments[0]));
            0
        }
        "setYBodyRot" => {
            entity.body_yaw.store(float(arguments[0]));
            0
        }
        // The turn before, which only a client draws from.
        "set.yRotO" | "set.xRotO" => 0,
        "setXRot" => {
            entity.pitch.store(float(arguments[0]));
            0
        }
        "getEyeHeight" => single(entity.get_eye_height() as f32),
        "getEyeY" => bits(entity.get_eye_y()),
        // `gameEvent(event)` and `gameEvent(event, who)`, where the entity is.
        "gameEvent" => {
            let Some(Object::ServerConstant(_, event)) = argument(arguments[0]) else { return Some(None) };
            entity.world.load().emit_game_event(event.to_ascii_lowercase(), at);
            0
        }
        "getEyePosition" => vec3(entity.get_eye_pos()),
        "getLookAngle" | "getViewVector" | "getForward" => view(entity.pitch.load(), entity.yaw.load()),
        "calculateViewVector" => view(float(arguments[0]), float(arguments[1])),
        "getBbWidth" => single(entity.entity_dimension.load().width),
        "getBbHeight" => single(entity.entity_dimension.load().height),
        "getBoundingBox" | "makeBoundingBox" => {
            let area = entity.bounding_box.load();
            add(Object::Aabb([area.min.x, area.min.y, area.min.z, area.max.x, area.max.y, area.max.z]))
        }
        "getDimensions" => {
            let size = entity.entity_dimension.load();
            return Some(values::helper(
                "dimensions",
                "(FFFI)Ljava/lang/Object;",
                &[single(size.width), single(size.height), single(entity.get_eye_height() as f32), 0],
            ));
        }
        "setBoundingBox" => {
            let Some(Object::Aabb([x1, y1, z1, x2, y2, z2])) = argument(arguments[0]) else { return Some(None) };
            entity.bounding_box.store(BoundingBox::new(Vector3::new(x1, y1, z1), Vector3::new(x2, y2, z2)));
            0
        }
        // The box of a pose at the origin.
        "getLocalBoundsForPose" => {
            let size = entity.get_dimensions(pose_of(arguments[0])?);
            let (half, height) = (f64::from(size.width) / 2.0, f64::from(size.height));
            add(Object::Aabb([-half, 0.0, -half, half, height, half]))
        }
        "setPose" => {
            entity.set_pose(pose_of(arguments[0])?);
            0
        }
        "getDismountPoses" => return Some(values::helper("dismountPoses", "(Z)Ljava/lang/Object;", &[body.get_player().is_some().into()])),
        // Straight up in every vanilla type, so the entity's turn does not move it.
        "getVehicleAttachmentPoint" => {
            let kind = entity.entity_type;
            let sizes = kind.pose_dimensions(entity.pose.load(), entity.age.load(Relaxed) < 0);
            let [x, y, z] = sizes.map_or(kind.attachments.vehicle, |sizes| sizes.attachments.vehicle);
            vec3(Vector3::new(x, y, z) * f64::from(entity.scale.load()))
        }
        "getPose" | "hasPose" => {
            let pose = values::helper("direction", "(II)Ljava/lang/Object;", &[4, pose(entity.pose.load())])?;
            if name == "getPose" { pose } else { (pose == arguments[0]).into() }
        }
        "distanceToSqr" | "distanceTo" if descriptor.starts_with("(Lnet/minecraft/world/entity/Entity;)") => {
            let apart = from(other()?.get_entity().pos.load());
            if name == "distanceTo" { single(apart.sqrt() as f32) } else { bits(apart) }
        }
        "distanceToSqr" => bits(from(point(arguments)?)),
        "distanceTo" => single(from(point(arguments)?).sqrt() as f32),
        "closerThan" if arguments.len() == 2 => (from(point(&arguments[..1])?) < double(arguments[1]).powi(2)).into(),
        "getDeltaMovement" | "getKnownMovement" => {
            vec3(if name == "getKnownMovement" { body.known_movement() } else { entity.velocity.load() })
        }
        "setDeltaMovement" | "addDeltaMovement" | "push" if name != "push" || arguments.len() == 3 => {
            let by = point(arguments)?;
            let now = entity.velocity.load();
            entity.set_velocity(if name == "setDeltaMovement" { by } else { Vector3::new(now.x + by.x, now.y + by.y, now.z + by.z) });
            0
        }
        "push" => {
            body.push(other()?.as_ref());
            0
        }
        // A vehicle seats its rider, which its client does too.
        "setPosRaw" => {
            entity.set_pos(point(arguments)?);
            0
        }
        "setPos" if entity.has_vehicle() => {
            entity.set_pos(point(arguments)?);
            0
        }
        "teleportTo" | "moveTo" | "setPos" | "dismountTo" if descriptor.starts_with("(DDD") || arguments.len() == 1 => {
            let to = point(arguments)?;
            let look = descriptor.starts_with("(DDDFF)").then(|| (float(arguments[3]), float(arguments[4])));
            let world = entity.world.load_full();
            body.clone().teleport(to, look.map(|(yaw, _)| yaw), look.map(|(_, pitch)| pitch), world);
            0
        }
        "onGround" => entity.on_ground.load(Relaxed).into(),
        "isInWater" | "isInWaterOrBubble" => entity.is_in_water().into(),
        "isInWaterOrRain" | "isInWaterRainOrBubble" => entity.is_in_water_or_rain().into(),
        "isUnderWater" => entity.is_under_water().into(),
        "isInLava" => entity.touching_lava.load(Relaxed).into(),
        "isInLiquid" => entity.is_in_liquid().into(),
        "isEyeInFluid" => entity.is_submerged_in(fluid(arguments[0])?).into(),
        "getFluidHeight" => bits(if fluid(arguments[0])? == &Fluid::WATER { entity.water_height.load() } else { entity.lava_height.load() }),
        "isOnFire" => entity.is_on_fire().into(),
        "getRemainingFireTicks" => entity.fire_ticks.load(Relaxed).into(),
        "igniteForSeconds" => {
            body.set_on_fire_for(float(arguments[0]));
            0
        }
        "clearFire" => {
            entity.fire_ticks.store(0, Relaxed);
            0
        }
        "getTicksFrozen" => entity.get_frozen_ticks().into(),
        "get.isInPowderSnow" | "get.wasInPowderSnow" => entity.is_in_powder_snow().into(),
        "get.fallDistance" => single(entity.fall_distance.load() as f32),
        "resetFallDistance" => {
            entity.fall_distance.store(0.0);
            0
        }
        "get.tickCount" => entity.tick_count.load(Relaxed).into(),
        "get.horizontalCollision" => entity.horizontal_collision.load(Relaxed).into(),
        "get.noPhysics" => entity.no_physics.load(Relaxed).into(),
        "isAlive" => entity.is_alive().into(),
        "isInvisible" => entity.invisible.load(Relaxed).into(),
        "isSilent" => entity.is_silent().into(),
        "isNoGravity" => entity.has_no_gravity().into(),
        "isInvulnerable" => entity.invulnerable.load(Relaxed).into(),
        "isSprinting" => entity.is_sprinting().into(),
        "setSprinting" => {
            entity.set_sprinting(arguments[0] != 0);
            0
        }
        "setShiftKeyDown" => {
            entity.set_sneaking(arguments[0] != 0);
            0
        }
        "isSwimming" | "isVisuallySwimming" => entity.is_swimming().into(),
        "isDescending" | "isSteppingCarefully" | "isDiscrete" | "isSuppressingBounce" | "isShiftKeyDown" => entity.is_sneaking().into(),
        "isFallFlying" => entity.is_fall_flying().into(),
        "isPushable" => body.is_pushable().into(),
        "isPickable" => body.can_hit().into(),
        "canBeCollidedWith" => body.is_collidable(None).into(),
        "canBeHitByProjectile" => body.can_be_hit_by_projectile().into(),
        "isPassenger" => entity.has_vehicle().into(),
        "isVehicle" => entity.has_passengers().into(),
        "getVehicle" => entity_word(entity.get_vehicle()),
        "getRootVehicle" => match entity.get_root_vehicle() {
            Some(root) => living::word(root.as_ref()),
            None => living::word(body.as_ref()),
        },
        "getFirstPassenger" => {
            let first = entity.passengers.lock().unwrap_or_else(PoisonError::into_inner).first().cloned();
            entity_word(first)
        }
        "getControllingPassenger" => entity_word(body.get_controlling_passenger()),
        "hasControllingPassenger" => body.get_controlling_passenger().is_some().into(),
        "hasPassenger" => entity.has_passenger(other()?.get_entity().entity_id).into(),
        "isPassengerOfSameVehicle" => entity.is_passenger_of_same_vehicle(other()?.get_entity()).into(),
        // `Entity.startRiding(vehicle, force)`, on an entity of the mod's or of the server's.
        "startRiding" => {
            let vehicle = living::of_word(arguments[0]).or_else(other)?;
            let force = arguments.get(1).is_some_and(|&force| force != 0);
            let willing = force || !entity.is_sneaking() && entity.riding_cooldown.load(Relaxed) <= 0;
            (willing && vehicle.get_entity().add_passenger_with_force(vehicle.clone(), body.clone(), force)).into()
        }
        "get.boardingCooldown" => entity.riding_cooldown.load(Relaxed).into(),
        "set.boardingCooldown" => {
            entity.riding_cooldown.store(arguments[0] as i32, Relaxed);
            0
        }
        // The server saves its own riders.
        "saveAsPassenger" => 0,
        "stopRiding" | "removeVehicle" => {
            if let Some(vehicle) = entity.get_vehicle() {
                vehicle.get_entity().remove_passenger(entity.entity_id);
            }
            0
        }
        "getDisplayName" => add(texts::text(body.get_display_name())),
        "getName" => add(texts::text(body.get_name())),
        "getCustomName" => {
            let custom = entity.custom_name.load();
            custom.as_ref().as_ref().map_or(0, |custom| add(texts::text(custom.clone())))
        }
        // shortcut: the server's teams are not told to the mod (`level`'s scoreboard).
        "getTeam" => 0,
        "isAlliedTo" => other().is_some_and(|other| body.is_on_same_team(other.as_ref())).into(),
        "hasLineOfSight" => entity.has_line_of_sight(other()?.get_entity()).into(),
        "getDirection" | "getMotionDirection" => add(Object::Direction(entity.get_horizontal_facing().to_block_direction())),
        "hurt" => hurt(body, arguments[0], float(arguments[1]))?.into(),
        "kill" => {
            body.kill(body.as_ref());
            0
        }
        "discard" => {
            entity.remove();
            0
        }
        "getSoundSource" => super::level::named("net/minecraft/sounds/SoundSource", if body.get_player().is_some() { "PLAYERS" } else { "NEUTRAL" }),
        "playSound" => {
            let sound = super::level::sound_name(&argument(arguments[0])?)?;
            let (volume, pitch) = if arguments.len() > 1 { (float(arguments[1]), float(arguments[2])) } else { (1.0, 1.0) };
            let source = if body.get_player().is_some() { SoundCategory::Players } else { SoundCategory::Neutral };
            entity.world.load().play_custom_sound(&sound, source, &at, volume, pitch);
            0
        }
        _ => return None,
    }))
}

fn of_living(body: &Arc<dyn EntityBase>, alive: &LivingEntity, name: &str, arguments: &[i64]) -> Option<Option<i64>> {
    Some(Some(match name {
        "getHealth" => single(alive.health.load()),
        // shortcut: a mob's own head on the player is not counted; add it when a creature hunts by it.
        "getVisibilityPercent" => {
            let entity = body.get_entity();
            let hidden = if entity.is_sneaking() { 0.8 } else { 1.0 };
            bits(if entity.invisible.load(Relaxed) { hidden * 0.7 * 0.1 } else { hidden })
        }
        "getMaxHealth" => single(alive.get_max_health()),
        "setHealth" => {
            match body.get_player() {
                Some(player) => player.set_health(float(arguments[0])),
                None => alive.set_health(float(arguments[0])),
            }
            0
        }
        "heal" => {
            match body.get_player() {
                Some(player) => player.heal(float(arguments[0])),
                None => alive.heal(float(arguments[0])),
            }
            0
        }
        "getAbsorptionAmount" => single(alive.get_absorption()),
        "isAlive" => alive.is_alive().into(),
        "isDeadOrDying" => alive.is_dead_or_dying().into(),
        "isBaby" => alive.is_baby().into(),
        "isBlocking" => alive.is_blocking().into(),
        "isSleeping" => (alive.entity.pose.load() == pumpkin_data::entity::EntityPose::Sleeping).into(),
        "getSpeed" => single(alive.get_speed()),
        "getAttributeValue" => bits(alive.get_attribute_value(attribute(arguments[0])?)),
        "getAttributeBaseValue" => bits(alive.get_attribute_base(attribute(arguments[0])?)),
        // What a rider steers with.
        "get.xxa" => single(alive.movement_input.load().x as f32),
        "get.yya" => single(alive.movement_input.load().y as f32),
        "get.zza" => single(alive.movement_input.load().z as f32),
        "get.jumping" => alive.jumping.load(Relaxed).into(),
        "getScale" => single(alive.entity.scale.load()),
        "getLastHurtByMob" => entity_word(alive.get_last_hurt_by_mob()),
        "getLastHurtByMobTimestamp" => alive.get_last_hurt_by_mob_timestamp().into(),
        "getTarget" => entity_word(body.get_mob()?.get_mob_entity().get_target()),
        // Its target is what the mods ask a mob of the server's brain for, and `getTarget` tells
        // it: the brain they get remembers nothing.
        "getBrain" => super::values::helper("brain", "()Ljava/lang/Object;", &[])?,
        "getLastHurtMob" => {
            let id = alive.last_attacking_id.load(Relaxed);
            entity_word(alive.entity.world.load().get_entity_by_id(id))
        }
        "getLastHurtMobTimestamp" => alive.last_attack_time.load(Relaxed).into(),
        "getKillCredit" => entity_word(alive.get_kill_credit()),
        "isUsingItem" => alive.item_in_use.lock().unwrap_or_else(PoisonError::into_inner).is_some().into(),
        "getUsedItemHand" => {
            let hand = *alive.active_hand.lock().unwrap_or_else(PoisonError::into_inner);
            super::level::hand(hand.unwrap_or(Hand::Right))
        }
        "getUseItem" => {
            let used = alive.item_in_use.lock().unwrap_or_else(PoisonError::into_inner).clone();
            add(Object::Stack(Rc::new(RefCell::new(used.unwrap_or_else(|| pumpkin_data::item_stack::ItemStack::EMPTY.clone())))))
        }
        "canBeSeenByAnyone" => body.can_be_seen_by_anyone().into(),
        "canBeSeenAsEnemy" => body.can_be_seen_as_enemy().into(),
        "swing" => {
            match argument(arguments[0]) {
                Some(Object::Hand(Hand::Left)) => alive.swing_off_hand(),
                _ => alive.swing_hand(),
            }
            0
        }
        "hasEffect" => alive.has_effect(effect(arguments[0])?).into(),
        "getEffect" => {
            let found = alive.get_effect(effect(arguments[0])?);
            let Some(Object::ServerConstant(_, field)) = argument(arguments[0]) else { return Some(None) };
            found.map_or(0, |found| add(Object::EffectInstance(field, found.duration, found.amplifier.into())))
        }
        "removeEffect" => alive.remove_effect(effect(arguments[0])?).into(),
        "addEffect" => {
            let Some(Object::EffectInstance(_, duration, amplifier)) = argument(arguments[0]) else { return Some(None) };
            alive
                .add_effect(pumpkin_data::potion::Effect {
                    effect_type: effect(arguments[0])?,
                    duration,
                    amplifier: amplifier.clamp(0, 255) as u8,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                })
                .into()
        }
        _ => return None,
    }))
}

/// The fields a mod's mixins add to players, by player and field: they outlive a respawn.
static MIXIN_FIELDS: Mutex<BTreeMap<(uuid::Uuid, String), i64>> = Mutex::new(BTreeMap::new());

/// Each player's bobber, a mod's entity: one no longer in the world is none.
static FISHING: Mutex<BTreeMap<uuid::Uuid, i64>> = Mutex::new(BTreeMap::new());

/// What a mod's mixin adds to a player: its fields, and the interface that names its methods.
fn of_mixin(player: &Arc<Player>, (class, name, descriptor): (&str, &str, &str), arguments: &[i64]) -> Option<i64> {
    if class == "PlayerSpawnerAccessor" {
        if name == "instanceof" {
            return Some(1);
        }
        let words: Vec<i64> = std::iter::once(add(Object::Player(player.clone()))).chain(arguments.iter().copied()).collect();
        let mixin = "com/cobblemon/mod/common/mixin/ServerPlayerMixin";
        return MODULE.get()?.call(mixin, name, descriptor, &words).ok().filter(|(status, _)| *status == 0).map(|(_, value)| value);
    }
    let (kind, field) = name.split_once('.')?;
    if !class.ends_with("Mixin") {
        return None;
    }
    let key = (player.gameprofile.id, field.to_owned());
    let mut fields = MIXIN_FIELDS.lock().unwrap_or_else(PoisonError::into_inner);
    match kind {
        "get" => Some(fields.get(&key).copied().unwrap_or(0)),
        "set" => {
            pumpkin_hybrid_compat::aot::general_runtime::retain_word(arguments[0]);
            fields.insert(key, arguments[0]);
            Some(0)
        }
        _ => None,
    }
}

fn of_player(player: &Arc<Player>, name: &str, descriptor: &str, arguments: &[i64]) -> Option<Option<i64>> {
    let part = |part: &'static str| add(Object::PlayerPart(part, player.clone()));
    Some(Some(match name {
        "getServer" | "get.server" => add(Object::Server(player.world().server.upgrade()?)),
        // shortcut: seen credits are not told to the mod, nor is a vanilla rod's bobber.
        "get.seenCredits" => 0,
        "get.fishing" => {
            let fishing = FISHING.lock().unwrap_or_else(PoisonError::into_inner).get(&player.gameprofile.id).copied();
            fishing.filter(|&bobber| super::living::of_word(bobber).is_some()).unwrap_or(0)
        }
        "set.fishing" => {
            pumpkin_hybrid_compat::aot::general_runtime::retain_word(arguments[0]);
            FISHING.lock().unwrap_or_else(PoisonError::into_inner).insert(player.gameprofile.id, arguments[0]);
            0
        }
        "getAbilities" => part("abilities"),
        "getFoodData" => part("food"),
        "getGameProfile" => part("profile"),
        "get.gameMode" => part("gameMode"),
        "hasInfiniteMaterials" => player.is_creative().into(),
        "isLocalPlayer" | "isBaby" | "isAutoSpinAttack" => 0,
        "isSleeping" => player.is_sleeping().into(),
        "getSleepTimer" => player.get_sleep_timer().into(),
        "isSecondaryUseActive" => player.get_entity().is_sneaking().into(),
        "startUsingItem" => {
            let Some(Object::Hand(hand)) = argument(arguments[0]) else { return Some(None) };
            let stack = player.inventory().get_stack_in_hand(hand);
            if !stack.is_empty() {
                let ticks = items::use_duration(player, hand, &stack);
                player.living_entity.set_active_hand(hand, stack, ticks);
            }
            0
        }
        "stopUsingItem" => {
            player.living_entity.clear_active_hand();
            0
        }
        "getOffhandItem" => add(super::items::in_hand(player, Hand::Left)),
        "setItemInHand" => {
            let Some(Object::Hand(hand)) = argument(arguments[0]) else { return Some(None) };
            let stack = items::with_stack(&argument(arguments[1])?, Clone::clone)?;
            player.inventory().set_stack_in_hand(hand, stack);
            0
        }
        "addItem" => {
            let given = argument(arguments[0])?;
            items::change_stack(&given, |stack| player.inventory().insert_stack_anywhere(stack))?.into()
        }
        "displayClientMessage" => {
            player.send_system_message_raw(&texts::read(arguments[0])?, arguments[1] != 0);
            0
        }
        "sendSystemMessage" => {
            player.send_system_message_raw(&texts::read(arguments[0])?, arguments.get(1).is_some_and(|&overlay| overlay != 0));
            0
        }
        "playNotifySound" => {
            let sound = super::level::sound_name(&argument(arguments[0])?)?;
            let source = match argument(arguments[1]) {
                Some(Object::ServerConstant(_, source)) => SoundCategory::from_name(&source.to_ascii_lowercase()),
                _ => None,
            };
            let at = player.get_entity().pos.load();
            player.play_custom_sound(&sound, source.unwrap_or(SoundCategory::Players), &at, float(arguments[2]), float(arguments[3]));
            0
        }
        // Vanilla's reach: its attributes, whose defaults these are.
        "canInteractWithEntity" => {
            let target = living::of_word(arguments[0]).or_else(|| living::base(&argument(arguments[0])?))?;
            player.can_interact_with_entity(&*target, double(arguments[1])).into()
        }
        "entityInteractionRange" => bits(player.living_entity.get_attribute_value(&Attributes::ENTITY_INTERACTION_RANGE)),
        "blockInteractionRange" => bits(player.living_entity.get_attribute_value(&Attributes::BLOCK_INTERACTION_RANGE)),
        "getLuck" => single(player.living_entity.get_attribute_value(&Attributes::LUCK) as f32),
        "hasPermissions" => (i64::from(player.permission_lvl.load() as u8) >= arguments[0]).into(),
        "closeContainer" => {
            super::menus::ask_close(player);
            0
        }
        "openMenu" => return Some(super::menus::ask(player, arguments[0])),
        "get.containerMenu" => super::menus::current(player),
        "drop" if descriptor.starts_with("(Lnet/minecraft/world/item/ItemStack;Z") => {
            let dropped = items::with_stack(&argument(arguments[0])?, Clone::clone)?;
            if !dropped.is_empty() {
                player.drop_item(dropped);
            }
            // shortcut: the item's entity is not told; no menu asks for it.
            0
        }
        "canInteractWithBlock" | "isWithinBlockInteractionRange" => match argument(arguments[0]) {
            Some(Object::Pos(x, y, z)) => {
                player.can_interact_with_block_at(&pumpkin_util::math::position::BlockPos::new(x, y, z), double(arguments[1])).into()
            }
            _ => return Some(None),
        },
        "updateTutorialInventoryAction" | "hasDisconnected" | "isChangingDimension" => 0,
        "createCommandSourceStack" => add(Object::Runner(Some(player.clone()))),
        "canUseSlot" => 1,
        "getEquipmentSlotForItem" => {
            // A mod's item says it itself, as vanilla's `Equipable`.
            match values::helper("wornIn", "(Ljava/lang/Object;)Ljava/lang/Object;", &[arguments[0]]) {
                Some(slot) if slot != 0 => slot,
                _ => {
                    let slot = items::with_stack(&argument(arguments[0])?, pumpkin_core::entity::mob::equipment::get_equipment_slot_for_item)?;
                    add(Object::Equipment(SLOTS.iter().find(|(_, of)| *of == slot)?.0))
                }
            }
        }
        "setItemSlot" => {
            let Some(Object::Equipment(slot)) = argument(arguments[0]) else { return Some(None) };
            let stack = items::with_stack(&argument(arguments[1])?, Clone::clone)?;
            let inventory = player.inventory();
            let index = match slot {
                "MAINHAND" => inventory.get_selected_slot().into(),
                _ => inventory.equipment_slot_index(&SLOTS.iter().find(|(name, _)| *name == slot)?.1)?,
            };
            inventory.set_slot(index, stack);
            0
        }
        "getHandSlots" => {
            let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for hand in [Hand::Right, Hand::Left] {
                pumpkin_hybrid_compat::aot::general_runtime::list_push(list, add(items::in_hand(player, hand)))?;
            }
            list
        }
        "canEat" => player.can_eat(arguments[0] != 0).into(),
        "canUseGameMasterBlocks" => (player.is_creative() && player.permission_lvl.load() as u8 >= 2).into(),
        "randomTeleport" => {
            let to = Vector3::new(double(arguments[0]), double(arguments[1]), double(arguments[2]));
            player.living_entity.random_teleport(&**player, to, arguments[3] != 0, |_| false).into()
        }
        "getMainArm" => return Some(values::helper("direction", "(II)Ljava/lang/Object;", &[5, 1])),
        "teleportTo" if descriptor.starts_with("(DDD)") => {
            let at = Vector3::new(double(arguments[0]), double(arguments[1]), double(arguments[2]));
            let body: Arc<dyn EntityBase> = player.clone();
            body.teleport(at, None, None, player.get_entity().world.load_full());
            0
        }
        _ => return None,
    }))
}

/// `EquipmentSlot` by vanilla's names.
const SLOTS: [(&str, EquipmentSlot); 6] = [
    ("MAINHAND", EquipmentSlot::MAIN_HAND),
    ("OFFHAND", EquipmentSlot::OFF_HAND),
    ("FEET", EquipmentSlot::FEET),
    ("LEGS", EquipmentSlot::LEGS),
    ("CHEST", EquipmentSlot::CHEST),
    ("HEAD", EquipmentSlot::HEAD),
];

fn player_part(part: &str, player: &Arc<Player>, name: &str, arguments: &[i64]) -> Option<i64> {
    let food = &player.hunger_manager;
    Some(match (part, name) {
        (_, "instanceof") => 1,
        ("advancements", _) => super::statistics::advancements(player, name, arguments)?,
        ("stats", _) => super::statistics::counter(player, name, arguments)?,
        ("profile", "getName" | "name") => string(&player.gameprofile.name),
        ("profile", "getId" | "id") => uuid(player.gameprofile.id)?,
        ("abilities", _) => {
            let mut abilities = player.abilities.lock().unwrap_or_else(PoisonError::into_inner);
            match name {
                "get.invulnerable" => abilities.invulnerable.into(),
                "get.flying" => abilities.flying.into(),
                "get.mayfly" => abilities.allow_flying.into(),
                "get.instabuild" => abilities.creative.into(),
                "get.mayBuild" => abilities.allow_modify_world.into(),
                "getFlyingSpeed" => single(abilities.fly_speed),
                "getWalkingSpeed" => single(abilities.walk_speed),
                "set.flying" | "set.mayfly" => {
                    let on = arguments[0] != 0;
                    if name == "set.flying" { abilities.flying = on } else { abilities.allow_flying = on }
                    0
                }
                _ => return None,
            }
        }
        ("food", "getFoodLevel") => food.level.load().into(),
        ("food", "getSaturationLevel") => single(food.saturation.load()),
        ("food", "needsFood") => (food.level.load() < 20).into(),
        ("food", "setFoodLevel") => {
            player.set_food_level(arguments[0].clamp(0, 20) as u8);
            0
        }
        ("food", "setSaturation") => {
            food.set_saturation(float(arguments[0]));
            0
        }
        ("food", "addExhaustion") => {
            food.add_exhaustion(float(arguments[0]));
            0
        }
        // 1.21.1's `FoodData.add(food, saturation)`, the saturation already worked out.
        ("food", "add") => {
            food.eat(player, arguments[0].clamp(0, 20) as u8, float(arguments[1]));
            0
        }
        ("food", "eat") if arguments.len() == 2 => {
            let (food_level, modifier) = (arguments[0].clamp(0, 20) as u8, float(arguments[1]));
            food.eat(player, food_level, f32::from(food_level) * modifier * 2.0);
            0
        }
        ("gameMode", "getGameModeForPlayer") => {
            let mode = format!("{:?}", player.gamemode.load()).to_ascii_uppercase();
            super::level::named("net/minecraft/world/level/GameType", &mode)
        }
        ("gameMode", "isCreative") => player.is_creative().into(),
        ("gameMode", "isSurvival") => {
            matches!(player.gamemode.load(), pumpkin_util::GameMode::Survival | pumpkin_util::GameMode::Adventure).into()
        }
        _ => return None,
    })
}

/// Vanilla's own entity types.
fn entity_type(kind: &'static pumpkin_data::entity::EntityType, name: &str, arguments: &[i64]) -> Option<Option<i64>> {
    let [width, height] = kind.dimension;
    Some(Some(match name {
        "is" => match argument(arguments[0]) {
            Some(Object::Tag(_, tag)) => {
                super::items::tagged(pumpkin_data::tag::RegistryKey::EntityType, kind.id, &tag).into()
            }
            _ => return Some(None),
        },
        "instanceof" => 1,
        "getWidth" => single(width),
        "getHeight" => single(height),
        "getDimensions" => {
            return Some(values::helper("dimensions", "(FFFI)Ljava/lang/Object;", &[single(width), single(height), single(kind.eye_height), 0]));
        }
        "getDescriptionId" | "toString" => string(&format!("entity.minecraft.{}", kind.resource_name)),
        "toShortString" => string(kind.resource_name),
        "getDescription" => {
            let key = format!("entity.minecraft.{}", kind.resource_name);
            add(texts::text(pumpkin_util::text::TextComponent::translate(key, [])))
        }
        _ => return None,
    }))
}

/// The pose of a `Pose` of the module's.
fn pose_of(word: i64) -> Option<pumpkin_data::entity::EntityPose> {
    use pumpkin_data::entity::EntityPose::{
        Croaking, Crouching, Digging, Dying, Emerging, FallFlying, Inhaling, LongJumping, Roaring, Shooting, Sitting, Sleeping, Sliding,
        Sniffing, SpinAttack, Standing, Swimming, UsingTongue,
    };
    [
        Standing, FallFlying, Sleeping, Swimming, SpinAttack, Crouching, LongJumping, Dying, Croaking, UsingTongue, Sitting, Roaring,
        Sniffing, Emerging, Digging, Sliding, Shooting, Inhaling,
    ]
    .into_iter()
    .find(|&known| values::helper("direction", "(II)Ljava/lang/Object;", &[4, pose(known)]) == Some(word))
}

/// A pose's place in 1.21.1's `Pose`.
fn pose(pose: pumpkin_data::entity::EntityPose) -> i64 {
    // The same order as Pumpkin's.
    pose as i64
}
