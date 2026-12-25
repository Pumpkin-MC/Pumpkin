#![expect(
    clippy::redundant_pub_crate,
    reason = "the module is private and these re-exports stay crate-visible"
)]

pub(crate) use crate::entity::predicate::execution::{
    matches_block, matches_block_properties, matches_distance, matches_location,
    matches_loot_context,
};

#[cfg(test)]
use crate::entity::predicate::execution::matches_entity;

use pumpkin_data::{
    BlockStateId,
    advancement_condition::{ContextPredicate, CriterionConditions},
    item_stack::ItemStack,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    entity::{EntityBase, player::Player},
    world::loot::LootContextParameters,
};

pub(crate) use crate::entity::predicate::execution::DamageEventContext;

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
    matches_event_entity_at(predicate, player, subject, player.position(), None)
}

pub(crate) fn matches_event_entity_at(
    predicate: &ContextPredicate,
    player: &Player,
    subject: &dyn EntityBase,
    origin: Vector3<f64>,
    snapshot: Option<&crate::world::loot::EntityPredicateSnapshot>,
) -> bool {
    let world = player.world();
    matches_loot_context(
        predicate,
        &LootContextParameters {
            world: Some(&world),
            this_entity: Some(subject),
            position: Some(origin),
            entity_snapshot: snapshot,
            ..Default::default()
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
    let world = player.world();
    matches_loot_context(
        predicate,
        &LootContextParameters {
            world: Some(&world),
            this_entity: Some(player),
            position: Some(position.to_centered_f64()),
            block_state: Some(state.to_state()),
            tool: tool.cloned(),
            ..Default::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::player::advancement::predicate::matches_entity_predicate;
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        advancement_condition::{
            ContextEntity, DamageSourceContextPredicate, EntityFlag, EntityPart, FloatBounds,
        },
        damage::DamageType,
        data_component_impl::EquipmentSlot,
    };
    use pumpkin_data::{advancement_definition::AdvancementDefinition, dimension::Dimension};
    use pumpkin_util::identifier::Identifier;
    use pumpkin_util::{math::vector3::Vector3, random::RandomImpl};

    fn definition(
        context: &DefinitionCodecContext,
        predicate: &serde_json::Value,
    ) -> Result<AdvancementDefinition, String> {
        let source = serde_json::json!({"criteria":{"a":{"trigger":"tick","conditions":{"player":predicate}}}});
        context.decode_advancement(Identifier::vanilla_static("test"), &source.to_string())
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers the shared predicate booleans, optional entities and random ordering"
    )]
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
        let optional_attacker = definition(
            &context,
            &serde_json::json!({
                "type": "inverted",
                "term": {"type": "entity_properties", "entity": "attacker"}
            }),
        )?;
        assert!(optional_attacker.criteria["a"].conditions().is_supported());
        assert!(
            !optional_attacker.criteria["a"]
                .conditions()
                .matches_player(&player)
        );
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
            banner_pattern::BannerPattern,
            data_component_impl::{
                BannerPatternHolder, BannerPatternLayer, BannerPatternsImpl, ItemNameImpl,
            },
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
                entity:
                    Some(ContextPredicate::Entity {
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
                (BannerPattern::Rhombus, DyeColor::Cyan),
                (BannerPattern::StripeBottom, DyeColor::LightGray),
                (BannerPattern::StripeCenter, DyeColor::Gray),
                (BannerPattern::Border, DyeColor::LightGray),
                (BannerPattern::StripeMiddle, DyeColor::Black),
                (BannerPattern::HalfHorizontal, DyeColor::LightGray),
                (BannerPattern::Circle, DyeColor::LightGray),
                (BannerPattern::Border, DyeColor::Black),
            ]
            .into_iter()
            .map(|(pattern, color)| BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(pattern),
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
        let arrow =
            crate::entity::r#type::from_type(&EntityType::ARROW, origin, &world, Uuid::new_v4());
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
