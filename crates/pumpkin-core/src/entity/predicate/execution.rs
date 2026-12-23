#![expect(
    clippy::redundant_pub_crate,
    reason = "the execution module is crate-private; helpers are re-exported within the crate"
)]

use crate::{
    data::datapack::resource_snapshot::ResourceSnapshot,
    entity::{
        EntityBase,
        player::{
            Player,
            advancement::{AdvancementProgress, CriterionProgress},
        },
    },
    world::{
        World,
        loot::{LootContextParameters, check_dynamic_condition},
    },
};
use pumpkin_data::{
    BlockStateId,
    advancement_condition::{
        ContextBlock, ContextEntity, ContextLocation, ContextPlayer, ContextPredicate, EntityFlag,
        EntityPart, FloatBounds, PlayerAdvancementPredicate, matches_id,
    },
    advancement_condition::{DamageContextPredicate, DamageSourceContextPredicate},
    damage::DamageType,
    data_component_impl::EquipmentSlot,
    tag::{RegistryKey, Taggable},
};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    random::RandomImpl,
};
use std::{cell::RefCell, sync::Arc};

thread_local! {
    static PREDICATE_SNAPSHOT: RefCell<Option<Arc<ResourceSnapshot>>> = const { RefCell::new(None) };
}

pub(crate) struct PredicateSnapshotGuard(Option<Arc<ResourceSnapshot>>);

impl PredicateSnapshotGuard {
    pub(crate) fn enter(snapshot: Arc<ResourceSnapshot>) -> Self {
        Self(PREDICATE_SNAPSHOT.with(|current| current.replace(Some(snapshot))))
    }
}

impl Drop for PredicateSnapshotGuard {
    fn drop(&mut self) {
        PREDICATE_SNAPSHOT.with(|current| current.replace(self.0.take()));
    }
}

#[expect(
    clippy::option_if_let_else,
    reason = "the two branches need different random sources"
)]
pub(crate) fn matches_loot_context(
    predicate: &ContextPredicate,
    params: &LootContextParameters<'_>,
) -> bool {
    let snapshot = params
        .predicates
        .is_none()
        .then(|| PREDICATE_SNAPSHOT.with(|current| current.borrow().clone()))
        .flatten();
    let bound = snapshot.as_ref().map(|snapshot| LootContextParameters {
        predicates: Some(&snapshot.predicates),
        ..params.clone()
    });
    let params = bound.as_ref().unwrap_or(params);
    if let Some(world) = params.world {
        let mut rng = world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        matches_loot_context_with_rng(predicate, params, &mut *rng)
    } else {
        let mut rng = pumpkin_util::random::xoroshiro128::Xoroshiro::from_seed(rand::random());
        matches_loot_context_with_rng(predicate, params, &mut rng)
    }
}

#[expect(
    clippy::option_if_let_else,
    clippy::too_many_lines,
    reason = "centralized condition dispatch keeps every predicate variant in one place"
)]
pub(crate) fn matches_loot_context_with_rng(
    predicate: &ContextPredicate,
    params: &LootContextParameters<'_>,
    rng: &mut impl RandomImpl,
) -> bool {
    match predicate {
        ContextPredicate::Constant(value) => *value,
        ContextPredicate::EnchantmentActive(expected) => {
            params.enchantment_active == Some(*expected)
        }
        ContextPredicate::Time {
            clock,
            period,
            bounds,
        } => {
            let time = if let Some(clock) = clock {
                params
                    .clock_times
                    .and_then(|times| times.get(clock).copied())
                    .or_else(|| {
                        if clock.namespace() != "minecraft" || clock.path() != "overworld" {
                            return None;
                        }
                        let server = params.world?.server.upgrade()?;
                        let world = server.get_world_from_dimension(
                            &pumpkin_data::dimension::Dimension::OVERWORLD,
                        );
                        Some(
                            world
                                .level_time
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .time_of_day,
                        )
                    })
            } else {
                crate::world::loot::context_world_time(params)
                    .and_then(|time| i64::try_from(time).ok())
            };
            time.is_some_and(|time| {
                let time = period.map_or(time, |period| time.wrapping_rem(period));
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "TimeCheck narrows clock time to a Java int"
                )]
                let time = time as i32;
                bounds.matches(i64::from(time))
            })
        }
        ContextPredicate::Reference(name) => {
            crate::world::loot::evaluate_predicate_with_rng(&name.to_string(), params, rng)
        }
        ContextPredicate::DamageSource(predicate) => {
            let (Some(kind), Some(world), Some(origin)) =
                (params.damage_type, params.world, params.position)
            else {
                return false;
            };
            predicate.as_ref().is_none_or(|predicate| {
                DamageEventContext {
                    kind,
                    direct: params.direct_killer_entity,
                    cause: params.killer_entity,
                    dealt: 0.0,
                    taken: 0.0,
                    blocked: false,
                }
                .matches_source(predicate, world, origin)
            })
        }
        ContextPredicate::AllOf(terms) => terms
            .iter()
            .all(|term| matches_loot_context_with_rng(term, params, rng)),
        ContextPredicate::AnyOf(terms) => terms
            .iter()
            .any(|term| matches_loot_context_with_rng(term, params, rng)),
        ContextPredicate::Inverted(term) => !matches_loot_context_with_rng(term, params, rng),
        ContextPredicate::Entity { target, predicate } => {
            let subject = match target.as_str() {
                "this" => params.this_entity,
                "attacker" => params.killer_entity,
                "direct_attacker" => params.direct_killer_entity,
                "attacking_player" => params.attacking_player,
                "target_entity" => params.target_entity,
                "interacting_entity" => params.interacting_entity,
                _ => return false,
            };
            predicate.as_ref().is_none_or(|predicate| {
                let (Some(subject), Some(world)) = (subject, params.world) else {
                    return false;
                };
                matches_entity_with_snapshot(
                    predicate,
                    subject,
                    world,
                    params.position,
                    params.entity_snapshot,
                )
            })
        }
        ContextPredicate::Location { offset, predicate } => params.position.is_some_and(|pos| {
            let position = [
                pos.x + f64::from(offset[0]),
                pos.y + f64::from(offset[1]),
                pos.z + f64::from(offset[2]),
            ];
            predicate.as_ref().is_none_or(|predicate| {
                if !predicate.requires_world() {
                    return predicate.matches_position(position);
                }
                params
                    .world
                    .is_some_and(|world| matches_location(predicate, world, position))
            })
        }),
        ContextPredicate::MatchBlock(predicate) => params
            .block_state
            .is_some_and(|state| matches_block(predicate, state.id)),
        ContextPredicate::MatchTool(predicate) => params.tool.as_ref().is_some_and(|tool| {
            predicate
                .as_ref()
                .is_none_or(|predicate| predicate.matches(tool))
        }),
        ContextPredicate::Weather {
            raining,
            thundering,
        } => {
            raining.is_none_or(|expected| {
                params
                    .is_raining
                    .or_else(|| params.world.map(World::is_raining))
                    == Some(expected)
            }) && thundering.is_none_or(|expected| {
                params
                    .is_thundering
                    .or_else(|| params.world.map(World::is_thunderstorm))
                    == Some(expected)
            })
        }
        ContextPredicate::RandomChance(chance) => rng.next_f32() < *chance,
        ContextPredicate::Loot(condition) => {
            let has_silk_touch = params.tool.as_ref().is_some_and(|tool| {
                tool.get_enchantment_level(&pumpkin_data::Enchantment::SILK_TOUCH) > 0
            });
            let has_shears = params
                .tool
                .as_ref()
                .is_some_and(|tool| tool.item == &pumpkin_data::item::Item::SHEARS);
            check_dynamic_condition(condition, has_silk_touch, has_shears, params, rng)
        }
    }
}

pub(crate) fn matches_entity(
    predicate: &ContextEntity,
    entity: &dyn EntityBase,
    world: &World,
    origin: pumpkin_util::math::vector3::Vector3<f64>,
) -> bool {
    matches_optional_entity(predicate, entity, world, Some(origin))
}

pub(crate) fn matches_optional_entity(
    predicate: &ContextEntity,
    entity: &dyn EntityBase,
    world: &World,
    origin: Option<Vector3<f64>>,
) -> bool {
    matches_entity_with_snapshot(predicate, entity, world, origin, None)
}

#[expect(
    clippy::too_many_lines,
    reason = "centralized entity predicate dispatch keeps every part in one place"
)]
pub(crate) fn matches_entity_with_snapshot(
    predicate: &ContextEntity,
    entity: &dyn EntityBase,
    world: &World,
    origin: Option<Vector3<f64>>,
    snapshot: Option<&crate::world::loot::EntityPredicateSnapshot>,
) -> bool {
    let snapshot = snapshot.filter(|snapshot| snapshot.entity_id == entity.get_entity().entity_id);
    predicate.0.iter().all(|part| match part {
        EntityPart::Types(types) => types.matches(
            RegistryKey::EntityType,
            entity.get_entity().entity_type.resource_name,
        ),
        EntityPart::VariantComponents(components) => {
            components.iter().all(|(component, expected)| {
                entity.get_component(*component).is_some_and(|actual| {
                    actual
                        .write_data()
                        .extract_string()
                        .is_some_and(|actual| matches_id(expected, actual))
                })
            })
        }
        EntityPart::Location(location) => {
            let pos = snapshot.map_or_else(
                || entity.get_entity().pos.load(),
                |snapshot| snapshot.position,
            );
            matches_location(location, world, [pos.x, pos.y, pos.z])
        }
        EntityPart::SteppingOn(location) => {
            let entity = entity.get_entity();
            entity.on_ground.load(std::sync::atomic::Ordering::Relaxed) && {
                let pos = entity.get_on_pos();
                matches_location(
                    location,
                    world,
                    [
                        f64::from(pos.0.x) + 0.5,
                        f64::from(pos.0.y) + 0.5,
                        f64::from(pos.0.z) + 0.5,
                    ],
                )
            }
        }
        EntityPart::Vehicle(vehicle) => entity
            .get_entity()
            .get_vehicle()
            .is_some_and(|entity| matches_optional_entity(vehicle, entity.as_ref(), world, origin)),
        EntityPart::Passenger(passenger) => {
            let passengers = entity
                .get_entity()
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            passengers
                .iter()
                .any(|entity| matches_optional_entity(passenger, entity.as_ref(), world, origin))
        }
        EntityPart::Lightning {
            blocks_set_on_fire,
            entity_struck,
        } => entity
            .cast_any()
            .downcast_ref::<crate::entity::lightning::LightningBoltEntity>()
            .is_some_and(|bolt| {
                blocks_set_on_fire
                    .as_ref()
                    .is_none_or(|bounds| bounds.matches(i64::from(bolt.get_blocks_set_on_fire())))
                    && entity_struck.as_ref().is_none_or(|predicate| {
                        bolt.hit_entities().iter().any(|entity| {
                            matches_optional_entity(predicate, entity.as_ref(), world, origin)
                        })
                    })
            }),
        EntityPart::CubeMob { size } => entity
            .get_mob()
            .and_then(crate::entity::mob::Mob::as_cube_mob)
            .is_some_and(|cube_mob| {
                size.as_ref()
                    .is_none_or(|bounds| bounds.matches(i64::from(cube_mob.get_size())))
            }),
        EntityPart::Sheep { sheared } => entity
            .cast_any()
            .downcast_ref::<crate::entity::passive::sheep::SheepEntity>()
            .is_some_and(|sheep| sheared.is_none_or(|expected| sheep.is_sheared() == expected)),
        EntityPart::Raider {
            has_raid,
            is_captain,
        } => entity
            .get_mob()
            .and_then(crate::entity::mob::Mob::as_raider)
            .is_some_and(|raider| {
                has_raid.is_none_or(|expected| raider.has_active_raid() == expected)
                    && is_captain.is_none_or(|expected| raider.is_captain() == expected)
            }),
        EntityPart::PeriodicTick(period) => {
            i64::from(
                entity
                    .get_entity()
                    .tick_count
                    .load(std::sync::atomic::Ordering::Relaxed),
            ) % period
                == 0
        }
        EntityPart::Movement(bounds) => {
            let movement = entity.known_movement().multiply(20.0, 20.0, 20.0);
            matches_movement(
                bounds,
                [movement.x, movement.y, movement.z],
                entity.get_entity().fall_distance.load(),
            )
        }
        EntityPart::MovementAffectedBy(location) => {
            let pos = entity
                .get_entity()
                .get_block_pos_below_that_affects_my_movement();
            matches_location(
                location,
                world,
                [
                    f64::from(pos.0.x) + 0.5,
                    f64::from(pos.0.y) + 0.5,
                    f64::from(pos.0.z) + 0.5,
                ],
            )
        }
        EntityPart::TargetedEntity(target) => entity
            .get_mob()
            .and_then(|mob| mob.get_mob_entity().get_target())
            .is_some_and(|target_entity| {
                matches_optional_entity(target, target_entity.as_ref(), world, origin)
            }),
        EntityPart::Team(team) => entity.get_team_name().is_some_and(|actual| actual == *team),
        EntityPart::Effects(effects) => entity.get_living_entity().is_some_and(|living| {
            let active = living
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .cloned()
                .collect::<Vec<_>>();
            effects.matches(&active)
        }),
        EntityPart::EntityTags {
            any_of,
            all_of,
            none_of,
        } => {
            let tags = entity
                .get_entity()
                .scoreboard_tags
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            any_of
                .as_ref()
                .is_none_or(|any_of| any_of.iter().any(|tag| tags.contains(tag)))
                && all_of
                    .as_ref()
                    .is_none_or(|all_of| all_of.iter().all(|tag| tags.contains(tag)))
                && none_of
                    .as_ref()
                    .is_none_or(|none_of| !none_of.iter().any(|tag| tags.contains(tag)))
        }
        EntityPart::FishingHook => {
            entity.get_entity().entity_type == &pumpkin_data::entity::EntityType::FISHING_BOBBER
        }
        EntityPart::Player(predicate) => entity.get_player().is_some_and(|player| {
            matches_player(predicate, player)
                && matches_looking_at(predicate.looking_at.as_deref(), player, world)
        }),
        EntityPart::PlayerLookingAt(predicate) => entity
            .get_player()
            .is_some_and(|player| matches_looking_at(predicate.as_deref(), player, world)),
        EntityPart::Flags(flags) => flags.iter().all(|(flag, expected)| {
            matches_flag(flag, entity).is_none_or(|actual| actual == *expected)
        }),
        EntityPart::Distance(bounds) => {
            let pos = snapshot.map_or_else(
                || entity.get_entity().pos.load(),
                |snapshot| snapshot.position,
            );
            origin.is_some_and(|origin| {
                matches_distance(
                    bounds,
                    [origin.x - pos.x, origin.y - pos.y, origin.z - pos.z],
                )
            })
        }
        EntityPart::Slots(requirements) => requirements.iter().all(|requirement| {
            requirement.slots.iter().any(|slot| {
                slot_stack(entity, *slot, snapshot)
                    .is_some_and(|stack| requirement.predicate.matches(&stack))
            })
        }),
        EntityPart::Equipment(slots) => {
            entity.get_living_entity().is_some()
                && slots.iter().all(|requirement| {
                    snapshot
                        .map_or_else(
                            || equipment_stack(entity, &requirement.slot),
                            |snapshot| Some(snapshot.equipment.get(&requirement.slot)),
                        )
                        .is_some_and(|stack| requirement.predicate.matches(&stack))
                })
        }
    })
}

fn equipment_stack(
    entity: &dyn EntityBase,
    slot: &EquipmentSlot,
) -> Option<pumpkin_data::item_stack::ItemStack> {
    let living = entity.get_living_entity()?;
    Some(if *slot == EquipmentSlot::MAIN_HAND {
        living.held_item(entity)
    } else if *slot == EquipmentSlot::OFF_HAND {
        living.off_hand_item(entity)
    } else {
        living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slot)
    })
}

fn slot_stack(
    entity: &dyn EntityBase,
    slot: usize,
    snapshot: Option<&crate::world::loot::EntityPredicateSnapshot>,
) -> Option<pumpkin_data::item_stack::ItemStack> {
    use pumpkin_data::slot_ranges::get_slot_range;
    use pumpkin_inventory::{
        inventory::Inventory, player::player_inventory::PlayerInventory,
        screen_handler::ScreenHandler,
    };
    if let Some(player) = entity.get_player() {
        if slot < PlayerInventory::MAIN_SIZE {
            return Some(player.inventory.get_slot(slot));
        }
        if let Some(index) = get_slot_range("enderchest.*")?
            .iter()
            .position(|id| *id == slot)
        {
            return Some(player.ender_chest_inventory.get_stack(index));
        }
        if get_slot_range("player.cursor")?.contains(&slot) {
            let handler = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            return Some(
                handler
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_behaviour()
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            );
        }
        if let Some(index) = get_slot_range("player.crafting.*")?
            .iter()
            .position(|id| *id == slot)
        {
            return player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_behaviour()
                .slots
                .get(index + 1)
                .map(|slot| slot.get_stack());
        }
    }
    for (name, equipment) in [
        ("weapon.mainhand", EquipmentSlot::MAIN_HAND),
        ("weapon.offhand", EquipmentSlot::OFF_HAND),
        ("armor.head", EquipmentSlot::HEAD),
        ("armor.chest", EquipmentSlot::CHEST),
        ("armor.legs", EquipmentSlot::LEGS),
        ("armor.feet", EquipmentSlot::FEET),
        ("armor.body", EquipmentSlot::BODY),
        ("saddle", EquipmentSlot::SADDLE),
    ] {
        if get_slot_range(name)?.contains(&slot) {
            return snapshot.map_or_else(
                || equipment_stack(entity, &equipment),
                |snapshot| Some(snapshot.equipment.get(&equipment)),
            );
        }
    }
    None
}

pub(crate) fn matches_looking_at(
    predicate: Option<&ContextEntity>,
    player: &Player,
    world: &World,
) -> bool {
    predicate.is_none_or(|predicate| {
        let from = player.get_eye_pos();
        let to = from + player.get_looking_vector() * 100.0;
        let search = pumpkin_util::math::boundingbox::BoundingBox::new(
            Vector3::new(from.x.min(to.x), from.y.min(to.y), from.z.min(to.z)),
            Vector3::new(from.x.max(to.x), from.y.max(to.y), from.z.max(to.z)),
        )
        .expand_all(1.0);
        crate::entity::projectile::nearest_entity_hit(
            player.get_entity(),
            world,
            &search,
            from,
            to,
            0.0,
            |entity| !entity.is_spectator(),
        )
        .is_some_and(|(target, _)| {
            matches_entity(predicate, target.as_ref(), world, player.position())
                && player.get_entity().has_line_of_sight(target.get_entity())
        })
    })
}

pub(crate) fn matches_player(predicate: &ContextPlayer, player: &Player) -> bool {
    use std::sync::atomic::Ordering;
    if predicate.level.as_ref().is_some_and(|bounds| {
        !bounds.matches(i64::from(player.experience_level.load(Ordering::Relaxed)))
    }) || predicate
        .food_level
        .as_ref()
        .is_some_and(|bounds| !bounds.matches(i64::from(player.hunger_manager.level.load())))
        || predicate.saturation.as_ref().is_some_and(|bounds| {
            !bounds.matches(f64::from(player.hunger_manager.saturation.load()))
        })
        || predicate.gamemodes.as_ref().is_some_and(|modes| {
            !modes
                .iter()
                .any(|mode| mode == player.gamemode.load().name())
        })
    {
        return false;
    }
    if !predicate.stats.is_empty() {
        let stats = player
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !predicate.stats.iter().all(|(category, id, bounds)| {
            bounds
                .as_ref()
                .is_none_or(|bounds| bounds.matches(i64::from(stats.get(*category, *id))))
        }) {
            return false;
        }
    }
    if !predicate
        .recipes
        .iter()
        .all(|(recipe, expected)| player.knows_recipe(recipe) == *expected)
    {
        return false;
    }
    if !predicate.advancements.is_empty() {
        let state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, expected) in &predicate.advancements {
            let Some(definition) = state.definitions.definitions.get(id) else {
                return false;
            };
            let progress = state.progress.map.get(id);
            let matches = match expected {
                PlayerAdvancementPredicate::Done(done) => {
                    progress.is_some_and(AdvancementProgress::is_done) == *done
                }
                PlayerAdvancementPredicate::Criteria(criteria) => {
                    criteria.iter().all(|(name, done)| {
                        definition.criteria.contains_key(name.as_str())
                            && progress
                                .and_then(|progress| progress.criteria.get(name.as_str()))
                                .is_some_and(CriterionProgress::is_done)
                                == *done
                    })
                }
            };
            if !matches {
                return false;
            }
        }
    }
    let input = player.last_input.load(Ordering::Relaxed).cast_unsigned();
    predicate
        .input
        .iter()
        .all(|(mask, expected)| (input & mask != 0) == *expected)
}

fn matches_flag(flag: &EntityFlag, entity: &dyn EntityBase) -> Option<bool> {
    use std::sync::atomic::Ordering::Relaxed;
    let base = entity.get_entity();
    match flag {
        EntityFlag::OnGround => Some(base.on_ground.load(Relaxed)),
        EntityFlag::OnFire => Some(entity.is_on_fire()),
        EntityFlag::Sneaking => Some(base.sneaking.load(Relaxed)),
        EntityFlag::Sprinting => Some(base.sprinting.load(Relaxed)),
        EntityFlag::Swimming => Some(base.swimming.load(Relaxed)),
        EntityFlag::InWater => Some(base.is_in_water()),
        EntityFlag::Flying => Some(entity.get_living_entity().is_some_and(|_| {
            base.is_fall_flying() || entity.get_player().is_some_and(Player::is_flying)
        })),
        EntityFlag::FallFlying => {
            entity.get_living_entity()?;
            Some(base.is_fall_flying())
        }
        EntityFlag::Baby => Some(entity.get_living_entity()?.is_baby()),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "DistancePredicate.matches narrows coordinate differences to float before arithmetic"
)]
pub(crate) fn matches_distance(bounds: &[Option<FloatBounds>; 5], delta: [f64; 3]) -> bool {
    let [x, y, z] = delta.map(|value| value as f32);
    for (bounds, value) in bounds[..3].iter().zip([x, y, z]) {
        if bounds
            .as_ref()
            .is_some_and(|bounds| !bounds.matches(f64::from(value.abs())))
        {
            return false;
        }
    }
    for (bounds, value) in bounds[3..]
        .iter()
        .zip([x * x + z * z, x * x + y * y + z * z])
    {
        if bounds.as_ref().is_some_and(|bounds| {
            let value = f64::from(value);
            bounds.min.is_some_and(|min| value < min * min)
                || bounds.max.is_some_and(|max| value > max * max)
        }) {
            return false;
        }
    }
    true
}

pub(crate) fn matches_movement(
    bounds: &[Option<FloatBounds>; 7],
    movement: [f64; 3],
    fall_distance: f64,
) -> bool {
    let [x, y, z] = movement;
    if bounds[..3]
        .iter()
        .zip([x, y, z])
        .any(|(bounds, value)| bounds.as_ref().is_some_and(|bounds| !bounds.matches(value)))
    {
        return false;
    }
    let speed_squared = x * x + y * y + z * z;
    let horizontal_speed_squared = x * x + z * z;
    bounds[3]
        .as_ref()
        .is_none_or(|bounds| bounds_squared(bounds, speed_squared))
        && bounds[4]
            .as_ref()
            .is_none_or(|bounds| bounds_squared(bounds, horizontal_speed_squared))
        && bounds[5]
            .as_ref()
            .is_none_or(|bounds| bounds.matches(y.abs()))
        && bounds[6]
            .as_ref()
            .is_none_or(|bounds| bounds.matches(fall_distance))
}

fn bounds_squared(bounds: &FloatBounds, value: f64) -> bool {
    bounds.min.is_none_or(|min| value >= min * min)
        && bounds.max.is_none_or(|max| value <= max * max)
}

pub(crate) fn matches_location(
    predicate: &ContextLocation,
    world: &World,
    position: [f64; 3],
) -> bool {
    if !predicate.matches_position(position) {
        return false;
    }
    if predicate
        .dimension
        .as_ref()
        .is_some_and(|expected| !matches_id(expected, world.dimension.minecraft_name))
    {
        return false;
    }
    let block_pos = BlockPos::containing(position[0], position[1], position[2]);
    if let Some(biomes) = &predicate.biomes {
        if !world.is_loaded(&block_pos) {
            return false;
        }
        let Some(raw_id) = world.level.try_get_biome_id(&block_pos) else {
            return false;
        };
        let name = world.server.upgrade().and_then(|server| {
            server
                .datapack_manager
                .dynamic_registry_manager
                .get_entry_id("minecraft:worldgen/biome", u32::from(raw_id))
        });
        if !name
            .as_ref()
            .is_some_and(|name| biomes.matches(RegistryKey::WorldgenBiome, name))
        {
            return false;
        }
    }
    if predicate.structures.as_ref().is_some_and(|structures| {
        !world.is_loaded(&block_pos)
            || !world
                .level
                .has_saved_structure_piece(&block_pos, |id| structures.matches_identifier(id))
    }) {
        return false;
    }
    if predicate.smokey.is_some_and(|expected| {
        !world.is_loaded(&block_pos)
            || crate::block::blocks::campfire::CampfireBlock::is_smokey_pos(world, &block_pos)
                != expected
    }) {
        return false;
    }
    if predicate.light.as_ref().is_some_and(|light| {
        !world.is_loaded(&block_pos)
            || !light.matches(i64::from(world.get_max_local_raw_brightness(&block_pos)))
    }) || predicate.can_see_sky.is_some_and(|expected| {
        !world.is_loaded(&block_pos) || expected != world.can_see_sky(&block_pos)
    }) {
        return false;
    }
    predicate.block.as_ref().is_none_or(|predicate| {
        world
            .get_block_state_if_loaded(&block_pos)
            .is_some_and(|state| matches_block(predicate, state.id))
    })
}

pub(crate) fn matches_block(predicate: &ContextBlock, state: BlockStateId) -> bool {
    let block = state.to_block();
    predicate
        .blocks
        .as_ref()
        .is_none_or(|blocks| blocks.matches(RegistryKey::Block, block.name))
        && matches_block_properties(block, state, &predicate.properties)
}

pub(crate) fn matches_block_properties(
    block: &pumpkin_data::Block,
    state: BlockStateId,
    properties: &[(String, String)],
) -> bool {
    properties.iter().all(|(name, value)| {
        block.parse_property(name, value).is_ok_and(|expected| {
            block
                .get_property(state, expected.key())
                .is_some_and(|actual| actual == expected)
        })
    })
}

#[derive(Clone, Copy)]
pub(crate) struct DamageEventContext<'a> {
    pub kind: DamageType,
    pub direct: Option<&'a dyn EntityBase>,
    pub cause: Option<&'a dyn EntityBase>,
    pub dealt: f32,
    pub taken: f32,
    pub blocked: bool,
}

impl DamageEventContext<'_> {
    pub(crate) fn matches(&self, predicate: &DamageContextPredicate, player: &Player) -> bool {
        let world = player.world();
        let origin = player.position();
        let matches_cause = predicate.source_entity.as_ref().is_none_or(|predicate| {
            self.cause
                .is_some_and(|entity| matches_entity(predicate, entity, &world, origin))
        });
        predicate
            .dealt
            .as_ref()
            .is_none_or(|bounds| bounds.matches(f64::from(self.dealt)))
            && predicate
                .taken
                .as_ref()
                .is_none_or(|bounds| bounds.matches(f64::from(self.taken)))
            && matches_cause
            && predicate
                .blocked
                .is_none_or(|expected| self.blocked == expected)
            && predicate
                .damage_type
                .as_ref()
                .is_none_or(|predicate| self.matches_source(predicate, &world, origin))
    }

    pub(crate) fn matches_source(
        &self,
        predicate: &DamageSourceContextPredicate,
        world: &World,
        origin: Vector3<f64>,
    ) -> bool {
        let matches = |condition: &Option<ContextEntity>, entity: Option<&dyn EntityBase>| {
            condition.as_ref().is_none_or(|condition| {
                entity.is_some_and(|entity| matches_entity(condition, entity, world, origin))
            })
        };
        predicate.tags.iter().all(|(types, expected)| {
            let matches = types.iter().any(|pattern| {
                pattern.strip_prefix('#').map_or_else(
                    || {
                        DamageType::from_name(pattern.strip_prefix("minecraft:").unwrap_or(pattern))
                            .is_some_and(|kind| kind.id == self.kind.id)
                    },
                    |tag| self.kind.is_tagged_with(tag).unwrap_or(false),
                )
            });
            matches == *expected
        }) && matches(&predicate.direct_entity, self.direct)
            && matches(&predicate.source_entity, self.cause)
            && predicate.is_direct.is_none_or(|expected| {
                let id = |entity: Option<&dyn EntityBase>| {
                    entity.map(|entity| entity.get_entity().entity_uuid)
                };
                (id(self.direct) == id(self.cause)) == expected
            })
    }
}

#[cfg(test)]
mod tests;
