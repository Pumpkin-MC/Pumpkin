use pumpkin_data::{
    BlockStateId,
    advancement_condition::{
        ContextBlock, ContextEntity, ContextLocation, ContextPredicate, CriterionConditions,
        DamageContextPredicate, DamageSourceContextPredicate, EntityFlag, EntityPart, FloatBounds,
    },
    damage::DamageType,
    data_component_impl::EquipmentSlot,
    item_stack::ItemStack,
    tag::{RegistryKey, Taggable},
};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    random::RandomImpl,
};

use crate::{
    entity::{EntityBase, player::Player},
    world::World,
};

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
        predicate
            .tags
            .iter()
            .all(|(types, expected)| {
                let matches = types.iter().any(|pattern| {
                    pattern.strip_prefix('#').map_or_else(
                        || {
                            DamageType::from_name(
                                pattern.strip_prefix("minecraft:").unwrap_or(pattern),
                            )
                            .is_some_and(|kind| kind.id == self.kind.id)
                        },
                        |tag| self.kind.is_tagged_with(tag).unwrap_or(false),
                    )
                });
                matches == *expected
            })
            && matches(&predicate.direct_entity, self.direct)
            && matches(&predicate.source_entity, self.cause)
            && predicate.is_direct.is_none_or(|expected| {
                let id = |entity: Option<&dyn EntityBase>| {
                    entity.map(|entity| entity.get_entity().entity_uuid)
                };
                (id(self.direct) == id(self.cause)) == expected
            })
    }
}

pub trait MatchesPlayerCondition {
    fn matches_player(&self, player: &Player) -> bool;
}

impl MatchesPlayerCondition for CriterionConditions {
    fn matches_player(&self, player: &Player) -> bool {
        match self {
            Self::WithPlayer {
                predicate,
                conditions,
            } => conditions.matches_player(player) && predicate.matches_player(player),
            _ => true,
        }
    }
}

impl MatchesPlayerCondition for ContextPredicate {
    fn matches_player(&self, player: &Player) -> bool {
        matches_event_entity(self, player, player)
    }
}

pub(crate) fn matches_event_entity(
    predicate: &ContextPredicate,
    player: &Player,
    subject: &dyn EntityBase,
) -> bool {
    let origin = player.position();
    matches_context(
        predicate,
        &Context {
            subject,
            world: &player.world(),
            origin,
            state: None,
            tool: None,
        },
    )
}

pub(crate) fn matches_block_location(
    predicate: &ContextPredicate,
    player: &Player,
    position: BlockPos,
    state: BlockStateId,
    tool: Option<&ItemStack>,
) -> bool {
    matches_context(
        predicate,
        &Context {
            subject: player,
            world: &player.world(),
            origin: position.to_centered_f64(),
            state: Some(state),
            tool,
        },
    )
}

struct Context<'a> {
    subject: &'a dyn EntityBase,
    world: &'a World,
    origin: Vector3<f64>,
    state: Option<BlockStateId>,
    tool: Option<&'a ItemStack>,
}

fn matches_context(predicate: &ContextPredicate, context: &Context<'_>) -> bool {
    let Context {
        subject,
        world,
        origin,
        state,
        tool,
    } = *context;
    match predicate {
        ContextPredicate::AllOf(terms) => terms.iter().all(|term| matches_context(term, context)),
        ContextPredicate::AnyOf(terms) => terms.iter().any(|term| matches_context(term, context)),
        ContextPredicate::Inverted(term) => !matches_context(term, context),
        ContextPredicate::Entity { target, predicate } => {
            target == "this"
                && predicate
                    .as_ref()
                    .is_none_or(|predicate| matches_entity(predicate, subject, world, origin))
        }
        ContextPredicate::Location { offset, predicate } => {
            predicate.as_ref().is_none_or(|predicate| {
                let pos = origin;
                matches_location(
                    predicate,
                    world,
                    [
                        pos.x + f64::from(offset[0]),
                        pos.y + f64::from(offset[1]),
                        pos.z + f64::from(offset[2]),
                    ],
                )
            })
        }
        ContextPredicate::MatchBlock(predicate) => {
            state.is_some_and(|state| matches_block(predicate, state))
        }
        ContextPredicate::MatchTool(predicate) => tool.is_some_and(|tool| {
            predicate
                .as_ref()
                .is_none_or(|predicate| predicate.matches(tool))
        }),
        ContextPredicate::Weather {
            raining,
            thundering,
        } => {
            raining.is_none_or(|expected| world.is_raining() == expected)
                && thundering.is_none_or(|expected| world.is_thunderstorm() == expected)
        }
        ContextPredicate::RandomChance(chance) => {
            world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next_f32()
                < *chance
        }
    }
}

pub(super) fn matches_entity(
    predicate: &ContextEntity,
    entity: &dyn EntityBase,
    world: &World,
    origin: pumpkin_util::math::vector3::Vector3<f64>,
) -> bool {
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
                        .is_some_and(|actual| super::matches_id(expected, actual))
                })
            })
        }
        EntityPart::Location(location) => {
            let pos = entity.get_entity().pos.load();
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
            .is_some_and(|entity| matches_entity(vehicle, entity.as_ref(), world, origin)),
        EntityPart::Passenger(passenger) => {
            let passengers = entity
                .get_entity()
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            passengers
                .iter()
                .any(|entity| matches_entity(passenger, entity.as_ref(), world, origin))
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
                        bolt.hit_entities()
                            .iter()
                            .any(|entity| matches_entity(predicate, entity.as_ref(), world, origin))
                    })
            }),
        EntityPart::PlayerLookingAt(predicate) => entity.get_player().is_some_and(|player| {
            predicate.as_ref().is_none_or(|predicate| {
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
        }),
        EntityPart::Flags(flags) => flags.iter().all(|(flag, expected)| {
            matches_flag(flag, entity).is_none_or(|actual| actual == *expected)
        }),
        EntityPart::Distance(bounds) => {
            let pos = entity.get_entity().pos.load();
            matches_distance(
                bounds,
                [origin.x - pos.x, origin.y - pos.y, origin.z - pos.z],
            )
        }
        EntityPart::Equipment(slots) => {
            let Some(living) = entity.get_living_entity() else {
                return false;
            };
            slots.iter().all(|requirement| {
                let slot = &requirement.slot;
                let predicate = &requirement.predicate;
                let stack = if *slot == EquipmentSlot::MAIN_HAND {
                    living.held_item(entity)
                } else if *slot == EquipmentSlot::OFF_HAND {
                    living.off_hand_item(entity)
                } else {
                    living
                        .entity_equipment
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(slot)
                };
                predicate.matches(&stack)
            })
        }
    })
}

fn matches_flag(flag: &EntityFlag, entity: &dyn EntityBase) -> Option<bool> {
    use std::sync::atomic::Ordering::Relaxed;
    let base = entity.get_entity();
    Some(match flag {
        EntityFlag::OnGround => base.on_ground.load(Relaxed),
        EntityFlag::OnFire => entity.is_on_fire(),
        EntityFlag::Sneaking => base.sneaking.load(Relaxed),
        EntityFlag::Sprinting => base.sprinting.load(Relaxed),
        EntityFlag::Swimming => base.swimming.load(Relaxed),
        EntityFlag::InWater => base.is_in_water(),
        EntityFlag::Flying => entity.get_living_entity().is_some_and(|_| {
            base.is_fall_flying() || entity.get_player().is_some_and(Player::is_flying)
        }),
        EntityFlag::FallFlying => {
            entity.get_living_entity()?;
            base.is_fall_flying()
        }
        EntityFlag::Baby => entity.get_living_entity()?.is_baby(),
    })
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

pub(crate) fn matches_location(
    predicate: &ContextLocation,
    world: &World,
    position: [f64; 3],
) -> bool {
    if predicate
        .position
        .iter()
        .zip(position)
        .any(|(bounds, actual)| {
            bounds
                .as_ref()
                .is_some_and(|bounds| !bounds.matches(actual))
        })
    {
        return false;
    }
    if predicate
        .dimension
        .as_ref()
        .is_some_and(|expected| !super::matches_id(expected, world.dimension.minecraft_name))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::player::advancement::predicate::matches_entity_predicate;
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{advancement_definition::AdvancementDefinition, dimension::Dimension};
    use pumpkin_util::identifier::Identifier;

    fn definition(
        context: &DefinitionCodecContext,
        predicate: &serde_json::Value,
    ) -> Result<AdvancementDefinition, String> {
        let source = serde_json::json!({"criteria":{"a":{"trigger":"tick","conditions":{"player":predicate}}}});
        context.decode_advancement(Identifier::vanilla_static("test"), &source.to_string())
    }

    #[tokio::test]
    async fn context_booleans_optional_entities_and_event_order_match_vanilla()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::random::legacy_rand::LegacyRand;
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Context")?;
        let context = DefinitionCodecContext::new()?;
        let cases = [
            (r#"{"type":"all_of","terms":[]}"#, true),
            (r#"{"type":"any_of","terms":[]}"#, false),
            (
                r#"{"type":"inverted","term":{"type":"all_of","terms":[]}}"#,
                false,
            ),
            (
                r#"{"type":"any_of","terms":[{"type":"random_chance","chance":0},{"type":"random_chance","chance":1}]}"#,
                true,
            ),
            (
                r#"{"type":"all_of","terms":[{"type":"random_chance","chance":0},{"type":"inverted","term":{"type":"random_chance","chance":1}}]}"#,
                false,
            ),
            (
                r#"{"type":"entity_properties","entity":"this","predicate":{}}"#,
                true,
            ),
            (
                r#"{"type":"entity_properties","entity":"this","predicate":{"minecraft:location":{"dimension":"minecraft:the_end"}}}"#,
                false,
            ),
            (
                r#"{"type":"entity_properties","entity":"this","predicate":{"minecraft:location":{"dimension":"minecraft:overworld"}}}"#,
                true,
            ),
        ];
        for (predicate, expected) in cases {
            let value = serde_json::from_str(predicate)?;
            let definition = definition(&context, &value)?;
            let condition = definition.criteria["a"].conditions();
            assert!(condition.is_supported(), "{condition:?}");
            assert_eq!(condition.matches_player(&player), expected, "{condition:?}");
        }
        let unsupported = definition(
            &context,
            &serde_json::json!({
                "type": "inverted",
                "term": {"type": "entity_properties", "entity": "attacker"}
            }),
        )?;
        assert!(!unsupported.criteria["a"].conditions().is_supported());
        assert!(
            !ContextPredicate::Entity {
                target: "foo".to_owned(),
                predicate: None,
            }
            .matches_player(&player)
        );
        let definition = std::sync::Arc::new(definition(
            &context,
            &serde_json::json!({"type":"random_chance","chance":1}),
        )?);
        let id = {
            let mut state = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = definition.id.clone();
            state.set_player(&player);
            state.rebind(std::sync::Arc::new(
                pumpkin_data::advancement_definition::AdvancementDefinitions::new(
                    [(id.clone(), definition)].into(),
                )
                .into(),
            ));
            id
        };
        *world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = LegacyRand::from_seed(19);
        let mut expected = LegacyRand::from_seed(19);
        player.trigger_criterion_event("minecraft:tick", |_| false);
        assert_eq!(
            world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next_i32(),
            expected.next_i32()
        );
        assert!(
            !player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .progress
                .map
                .contains_key(&id)
        );
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn biome_predicates_use_runtime_ids_and_reject_unloaded_positions()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::{ChunkData, palette::BiomePalette};
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let registries = &server.datapack_manager.dynamic_registry_manager;
        let data = registries
            .get_entry_data("minecraft:worldgen/biome", "minecraft:plains")
            .ok_or("missing plains")?;
        let raw_id = u8::try_from(
            registries
                .register_entry(
                    "minecraft:worldgen/biome",
                    "example:custom".into(),
                    data,
                    u32::from(u8::MAX),
                )
                .map_err(|error| format!("{error:?}"))?,
        )?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Biome")?;
        let mut context = DefinitionCodecContext::new()?;
        context.insert(
            "minecraft:worldgen/biome",
            Identifier::parse("example:custom")?,
        );
        let definition = definition(
            &context,
            &serde_json::json!({"type":"entity_properties","entity":"this","predicate":{"minecraft:location":{"biomes":"example:custom"}}}),
        )?;
        let predicate = definition.criteria["a"].conditions();
        assert!(predicate.is_supported(), "{predicate:?}");
        assert!(!predicate.matches_player(&player));
        let pos = player.position();
        let pos = BlockPos::containing(pos.x, pos.y, pos.z);
        let chunk_pos = pos.chunk_position();
        let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
        for section in chunk
            .section
            .biome_sections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
        {
            for x in 0..BiomePalette::SIZE {
                for y in 0..BiomePalette::SIZE {
                    for z in 0..BiomePalette::SIZE {
                        section.set(x, y, z, raw_id);
                    }
                }
            }
        }
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(chunk_pos.x, chunk_pos.y), chunk);
        assert!(world.level.try_get_biome(&pos).is_none());
        assert!(predicate.matches_player(&player));
        world.level.loaded_chunks.remove(&chunk_pos);
        assert!(!predicate.matches_player(&player));
        assert!(world.level.loaded_chunks.is_empty());
        server.stop();
        server.shutdown().await;
        Ok(())
    }
    #[test]
    fn distance_uses_float_differences_and_squared_bounds() {
        let mut bounds = [None, None, None, None, None];
        bounds[3] = Some(FloatBounds {
            min: None,
            max: Some(16_777_216.0),
        });
        assert!(matches_distance(&bounds, [16_777_217.0, 0.0, 0.0]));
        assert!(!matches_distance(&bounds, [16_777_219.0, 0.0, 0.0]));
        bounds[3] = None;
        bounds[0] = Some(FloatBounds {
            min: Some(3.0),
            max: Some(3.0),
        });
        bounds[4] = Some(FloatBounds {
            min: Some(5.0),
            max: Some(5.0),
        });
        assert!(matches_distance(&bounds, [-3.0, 4.0, 0.0]));
        assert!(!matches_distance(&bounds, [-3.0, 4.0, 1.0]));
        assert!(matches_distance(&bounds, [f64::NAN, 4.0, 0.0]));
    }

    #[tokio::test]
    async fn nonliving_entities_ignore_baby_and_fall_flying_constraints()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let entity = crate::entity::Entity::new(
            world.clone(),
            pumpkin_util::math::vector3::Vector3::default(),
            &pumpkin_data::entity::EntityType::OAK_BOAT,
        );
        for expected in [false, true] {
            let predicate = ContextEntity(vec![EntityPart::Flags(vec![
                (EntityFlag::Baby, expected),
                (EntityFlag::FallFlying, expected),
                (EntityFlag::Flying, false),
            ])]);
            assert!(matches_entity(
                &predicate,
                &entity,
                &world,
                entity.pos.load()
            ));
        }
        Ok(())
    }
    #[tokio::test]
    async fn placed_bookshelf_checks_the_adjacent_comparators_orientation()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{Block, item::Item};
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Bookshelf")?;
        let id = Identifier::vanilla_static("adventure/read_power_of_chiseled_bookshelf");
        let snapshot = server.advancement_manager.definitions.load_full();
        let conditions = snapshot.definitions[&id].criteria["chiseled_bookshelf"].conditions();
        let CriterionConditions::BlockLocation(predicate) = conditions.as_ref() else {
            return Err(format!("Expected placement conditions, received {conditions:?}").into());
        };

        let position = BlockPos::new(8, 64, 8);
        let chunk = position.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let shelf = Block::CHISELED_BOOKSHELF.default_state.id;
        let tool = ItemStack::new(1, &Item::CHISELED_BOOKSHELF);
        let flags = BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE;
        let neighbor = BlockPos::new(8, 64, 9);
        let matches = || matches_block_location(predicate, &player, position, shelf, Some(&tool));
        assert!(!matches());
        for (facing, expected) in [("south", false), ("north", true)] {
            let comparator = &Block::COMPARATOR;
            let property = comparator
                .parse_property("facing", facing)
                .map_err(|error| format!("invalid comparator property: {error:?}"))?;
            let state = comparator
                .with_property(comparator.default_state.id, property)
                .ok_or("missing comparator state")?;
            world.set_block_state(&neighbor, state, flags);
            assert_eq!(matches(), expected);
        }
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn powder_snow_criterion_requires_ground_boots_and_the_actual_block()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{Block, BlockStateId, item::Item, item_stack::ItemStack};
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
        use std::sync::atomic::Ordering::Relaxed;
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Snow")?;
        let (_, source) = pumpkin_data::advancement_definition::VANILLA_ADVANCEMENTS
            .iter()
            .find(|(id, _)| *id == "minecraft:adventure/walk_on_powder_snow_with_leather_boots")
            .ok_or("missing Vanilla criterion")?;
        let context = DefinitionCodecContext::new()?;
        let definition = context.decode_advancement(Identifier::vanilla_static("test"), source)?;
        let predicate = definition
            .criteria
            .values()
            .next()
            .ok_or("missing criterion")?
            .conditions();
        assert!(predicate.is_supported(), "{predicate:?}");
        let base = player.get_entity();
        base.on_ground.store(true, Relaxed);
        let position = base.get_on_pos();
        let chunk = position.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let flags = BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE;
        world.set_block_state(&position, Block::POWDER_SNOW.default_state.id, flags);
        assert!(!predicate.matches_player(&player));
        player
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .equipment
            .insert(EquipmentSlot::FEET, ItemStack::new(1, &Item::LEATHER_BOOTS));
        assert!(predicate.matches_player(&player));
        base.on_ground.store(false, Relaxed);
        assert!(!predicate.matches_player(&player));
        base.on_ground.store(true, Relaxed);
        world.set_block_state(&position, BlockStateId::AIR, flags);
        assert!(!predicate.matches_player(&player));
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "Exercises three vanilla killed-entity predicates end to end"
    )]
    async fn killed_entity_criteria_match_distance_location_and_equipment()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{
            data_component_impl::{BannerPatternLayer, BannerPatternsImpl, ItemNameImpl},
            dye_color::DyeColor,
            entity::EntityType,
            item::Item,
            item_stack::ItemStack,
        };
        use uuid::Uuid;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Killed")?;
        let snapshot = server.advancement_manager.definitions.load_full();
        let predicate = |path: &'static str| -> Result<ContextEntity, Box<dyn std::error::Error>> {
            let definition = snapshot
                .definitions
                .get(&Identifier::vanilla_static(path))
                .ok_or("missing Vanilla criterion")?;
            let conditions = definition
                .criteria
                .values()
                .next()
                .ok_or("missing criterion")?
                .conditions();
            let CriterionConditions::KilledByEntity {
                entity: Some(ContextPredicate::Entity {
                    predicate: Some(entity),
                    ..
                }),
                ..
            } = conditions.as_ref()
            else {
                return Err(format!("unexpected conditions {conditions:?}").into());
            };
            Some(entity)
                .cloned()
                .ok_or_else(|| "missing entity predicate".into())
        };

        let origin = player.position();
        let skeleton = crate::entity::r#type::from_type(
            &EntityType::SKELETON,
            Vector3::new(origin.x + 50.0, origin.y, origin.z),
            &world,
            Uuid::new_v4(),
        );
        let sniper = predicate("adventure/sniper_duel")?;
        assert!(matches_entity_predicate(
            &sniper,
            &player,
            skeleton.as_ref()
        ));
        skeleton
            .get_entity()
            .pos
            .store(Vector3::new(origin.x + 49.999, origin.y, origin.z));
        assert!(!matches_entity_predicate(
            &sniper,
            &player,
            skeleton.as_ref()
        ));

        let uneasy = predicate("nether/uneasy_alliance")?;
        let ghast =
            crate::entity::r#type::from_type(&EntityType::GHAST, origin, &world, Uuid::new_v4());
        assert!(matches_entity_predicate(&uneasy, &player, ghast.as_ref()));
        let nether_folder = tempfile::tempdir()?;
        let nether = test_support::world_in_dimension(&nether_folder, Dimension::THE_NETHER);
        let nether_ghast =
            crate::entity::r#type::from_type(&EntityType::GHAST, origin, &nether, Uuid::new_v4());
        assert!(!matches_entity_predicate(
            &uneasy,
            &player,
            nether_ghast.as_ref()
        ));

        let voluntary = predicate("adventure/voluntary_exile")?;
        let pillager =
            crate::entity::r#type::from_type(&EntityType::PILLAGER, origin, &world, Uuid::new_v4());
        let living = pillager.get_living_entity().ok_or("missing Pillager")?;
        assert!(!matches_entity_predicate(
            &voluntary,
            &player,
            pillager.as_ref()
        ));
        let mut banner = ItemStack::new(1, &Item::WHITE_BANNER);
        banner.set_data_component(BannerPatternsImpl {
            layers: vec![
                ("minecraft:rhombus", DyeColor::Cyan),
                ("minecraft:stripe_bottom", DyeColor::LightGray),
                ("minecraft:stripe_center", DyeColor::Gray),
                ("minecraft:border", DyeColor::LightGray),
                ("minecraft:stripe_middle", DyeColor::Black),
                ("minecraft:half_horizontal", DyeColor::LightGray),
                ("minecraft:circle", DyeColor::LightGray),
                ("minecraft:border", DyeColor::Black),
            ]
            .into_iter()
            .map(|(pattern, color)| BannerPatternLayer {
                pattern: pattern.to_owned(),
                color,
            })
            .collect(),
        });
        banner.set_data_component(ItemNameImpl {
            name: "block.minecraft.ominous_banner".into(),
        });
        living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .equipment
            .insert(EquipmentSlot::HEAD, banner);
        assert!(matches_entity_predicate(
            &voluntary,
            &player,
            pillager.as_ref()
        ));

        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn damage_source_predicates_check_direct_source_tags_and_directness()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{advancement_condition::TagOrIdMatcher, entity::EntityType};
        use uuid::Uuid;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Damage")?;
        let origin = player.position();
        let arrow = crate::entity::r#type::from_type(
            &EntityType::ARROW,
            origin,
            &world,
            Uuid::new_v4(),
        );
        let entity = |kind: &'static str| {
            ContextEntity(vec![EntityPart::Types(TagOrIdMatcher {
                patterns: vec![kind.to_owned()],
                match_none: false,
            })])
        };
        let mut predicate = DamageSourceContextPredicate {
            tags: vec![(vec!["minecraft:arrow".to_owned()], true)],
            direct_entity: Some(entity("minecraft:arrow")),
            source_entity: Some(entity("minecraft:player")),
            is_direct: Some(false),
        };
        let event = DamageEventContext {
            kind: DamageType::ARROW,
            direct: Some(arrow.as_ref()),
            cause: Some(player.as_ref()),
            dealt: 0.0,
            taken: 0.0,
            blocked: false,
        };
        assert!(event.matches_source(&predicate, &world, origin));

        predicate.is_direct = Some(true);
        assert!(!event.matches_source(&predicate, &world, origin));
        predicate.is_direct = Some(false);
        predicate.tags[0].1 = false;
        assert!(!event.matches_source(&predicate, &world, origin));
        predicate.tags[0].1 = true;
        predicate.direct_entity = Some(entity("minecraft:skeleton"));
        assert!(!event.matches_source(&predicate, &world, origin));
        predicate.direct_entity = Some(entity("minecraft:arrow"));
        predicate.source_entity = Some(entity("minecraft:skeleton"));
        assert!(!event.matches_source(&predicate, &world, origin));

        let event = DamageEventContext {
            direct: None,
            ..event
        };
        predicate.source_entity = None;
        predicate.direct_entity = Some(ContextEntity(Vec::new()));
        assert!(!event.matches_source(&predicate, &world, origin));
        predicate.direct_entity = None;
        assert!(event.matches_source(&predicate, &world, origin));

        server.stop();
        server.shutdown().await;
        Ok(())
    }
}
