use crate::entity::player::advancement::PlayerAdvancement;
use crate::entity::player::advancement::predicate::{
    self, CriterionConditions, LiveEntityPredicate, MatchesPlayerCondition,
};
use crate::entity::{EntityBase, player::Player};
use pumpkin_data::{
    damage::DamageType, data_component_impl::EquipmentSlot, item_stack::ItemStack, tag::Taggable,
};
use pumpkin_util::math::position::BlockPos;

pub(crate) enum InventoryAdvancementEvent {
    SlotChanged(ItemStack, Vec<ItemStack>),
    Enchanted(ItemStack, i32),
    Crafted(String, Vec<ItemStack>),
    Brewed(pumpkin_data::data_component_impl::PotionContentsImpl),
}

#[derive(Clone)]
pub enum AdvancementTrigger {
    PlayerKilledEntity {
        origin: pumpkin_util::math::vector3::Vector3<f64>,
        entity_type_resource: String,
        horizontal_distance: f64,
        absolute_distance: f64,
        damage_type: DamageType,
        direct_entity_type: Option<&'static str>,
        victim: Option<std::sync::Arc<dyn EntityBase>>,
        victim_snapshot: Option<std::sync::Arc<crate::world::loot::EntityPredicateSnapshot>>,
        direct_entity: Option<std::sync::Arc<dyn EntityBase>>,
        cause_entity: Option<std::sync::Arc<dyn EntityBase>>,
    },
    TwoBirdsOneArrow,
    Arbalistic,
    EnterDimension {
        dimension: String,
    },
    SleptInBed,
    PlacedBlock {
        block_id: String,
    },
    FishedItem {
        item_id: String,
    },
    BredAnimal {
        parent_type: String,
    },
    PlayerHurtEntity {
        is_blocked: bool,
        is_projectile: bool,
        is_mace_smash: bool,
        damage: f64,
        direct_entity_type: Option<String>,
    },
    Bullseye,
    CuredZombieVillager,
    TradedWithVillager,
    AllayDropItemOnBlock {
        block_id: String,
        item_id: String,
    },
    ThrownItemPickedUpByPlayer {
        thrower_type: String,
    },
    Location,
    ItemUsedOnBlock {
        block_id: String,
        item_id: String,
        state: Option<(String, String)>,
        smokey: Option<bool>,
        biome: Option<String>,
    },
    TameAnimal {
        entity_type: String,
    },
    UsingItem {
        item_id: String,
        looking_at: Option<String>,
    },
    ConstructBeacon {
        level: i32,
    },
    PlayerGeneratesContainerLoot {
        loot_table_id: String,
    },
    EnchantedItem {
        levels: i32,
    },
    ItemDurabilityChanged {
        item_id: String,
        vehicle_type: Option<String>,
    },
    Levitation {
        distance_y: f64,
    },
    FallFromHeight {
        distance_y: f64,
        from_y: f64,
        to_y: f64,
    },
    FallAfterExplosion {
        distance_y: f64,
        cause: String,
    },
    NetherTravel {
        distance_horizontal: f64,
    },
    RideEntityInLava {
        distance_horizontal: f64,
        dimension: String,
        vehicle_type: Option<String>,
    },
    AvoidVibration,
    BeeNestDestroyed {
        block_id: String,
        tool: ItemStack,
        num_bees_inside: i32,
    },
    ChanneledLightning {
        victim_type: String,
    },
    LightningStrike {
        bystander_type: Option<String>,
        blocks_set_on_fire: i32,
        distance: f64,
    },
    HeroOfTheVillage,
    ThrownItemPickedUpByEntity {
        entity_type: String,
        item_id: String,
        is_baby: bool,
        player_wearing_safe_armor: bool,
    },
    PlayerShearedEquipment {
        entity_type: String,
        item_id: String,
    },
    StartedRiding {
        vehicle_type: Option<String>,
        passenger_type: Option<String>,
    },
    SummonedEntity {
        entity_type: String,
    },
    CrafterRecipeCrafted {
        recipe_id: String,
    },
    SpearMobs {
        count: i32,
    },
    Tick,
}

impl Player {
    pub(crate) fn trigger_breeding(
        &self,
        parent: &dyn EntityBase,
        partner: &dyn EntityBase,
        child: Option<&dyn EntityBase>,
    ) {
        self.trigger_criterion_event("minecraft:bred_animals", |condition| match condition {
            CriterionConditions::BreedEntities {
                parent: parent_condition,
                partner: partner_condition,
                child: child_condition,
            } => {
                let matches = |condition: &Option<_>, entity| {
                    condition.as_ref().is_none_or(|condition| {
                        predicate::matches_event_entity(condition, self, entity)
                    })
                };
                child_condition.as_ref().is_none_or(|condition| {
                    child.is_some_and(|child| {
                        predicate::matches_event_entity(condition, self, child)
                    })
                }) && (matches(parent_condition, parent) && matches(partner_condition, partner)
                    || matches(parent_condition, partner) && matches(partner_condition, parent))
            }
            CriterionConditions::BredAnimals(predicate) => {
                predicate.matches(parent.get_entity().entity_type.resource_name)
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_taming(&self, entity: &dyn EntityBase) {
        self.trigger_criterion_event("minecraft:tame_animal", |condition| match condition {
            CriterionConditions::TameEntity(condition) => {
                predicate::matches_event_entity(condition, self, entity)
            }
            CriterionConditions::TameAnimal(predicate) => {
                predicate.matches(entity.get_entity().entity_type.resource_name, None, None)
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_block_location(
        &self,
        trigger: &str,
        position: BlockPos,
        tool: &pumpkin_data::item_stack::ItemStack,
    ) {
        let world = self.world();
        let state = world.get_block_state(&position).id;
        self.trigger_criterion_event(trigger, |condition| match condition {
            CriterionConditions::BlockLocation(predicate) => {
                predicate::matches_block_location(predicate, self, position, state, Some(tool))
            }
            CriterionConditions::PlacedBlock(predicate) => {
                predicate.matches(state.to_block().name, Some(tool.item.registry_key))
            }
            CriterionConditions::AllayDropItemOnBlock(predicate) => predicate.matches(
                state.to_block().name,
                tool.item.registry_key,
                None,
                None,
                None,
            ),
            CriterionConditions::ItemUsedOnBlock(predicate) => {
                let smokey =
                    crate::block::blocks::campfire::CampfireBlock::is_smokey_pos(&world, &position);
                let biome = world.get_biome(&position);
                let lit = state
                    .to_block()
                    .property_values(state)
                    .find(|property| property.key().to_str() == "lit")
                    .map(|property| ("lit", property.value_str()));
                predicate.matches(
                    state.to_block().name,
                    tool.item.registry_key,
                    lit,
                    Some(smokey),
                    Some(biome.registry_id),
                )
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_block_contact(&self, trigger: &str, state: pumpkin_data::BlockStateId) {
        self.trigger_criterion_event(trigger, |conditions| {
            matches!(conditions, CriterionConditions::BlockContact(block)
                if predicate::matches_block(block, state))
        });
    }

    pub(crate) fn trigger_block_use(
        &self,
        trigger: &str,
        position: BlockPos,
        tool: Option<&ItemStack>,
    ) {
        let state = self.world().get_block_state(&position).id;
        self.trigger_criterion_event(trigger, |conditions| {
            matches!(conditions, CriterionConditions::BlockUse(location)
            if location.as_ref().is_none_or(|location| {
                predicate::matches_block_location(location, self, position, state, tool)
            }))
        });
    }

    pub(crate) fn trigger_ender_eye(&self, target: BlockPos) {
        let pos = self.position();
        let dx = pos.x - f64::from(target.0.x);
        let dz = pos.z - f64::from(target.0.z);
        let distance_squared = dx * dx + dz * dz;
        self.trigger_criterion_event("minecraft:used_ender_eye", |conditions| {
            matches!(conditions, CriterionConditions::EnderEyeDistance(distance)
            if distance.as_ref().is_none_or(|bounds| {
                bounds.min.is_none_or(|min| distance_squared >= min * min)
                    && bounds.max.is_none_or(|max| distance_squared <= max * max)
            }))
        });
    }

    pub(crate) fn trigger_fishing_catch(
        &self,
        rod: &pumpkin_data::item_stack::ItemStack,
        hooked: &dyn EntityBase,
        caught: &[pumpkin_data::item_stack::ItemStack],
    ) {
        let hooked_item = hooked
            .cast_any()
            .downcast_ref::<crate::entity::item::ItemEntity>()
            .map(|item| {
                item.get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            });
        let items = || hooked_item.iter().chain(caught);
        self.trigger_criterion_event(
            "minecraft:fishing_rod_hooked",
            |condition| match condition {
                CriterionConditions::FishingCatch {
                    rod: rod_condition,
                    entity,
                    item,
                } => {
                    rod_condition
                        .as_ref()
                        .is_none_or(|predicate| predicate.matches(rod))
                        && entity.as_ref().is_none_or(|predicate| {
                            predicate::matches_event_entity(predicate, self, hooked)
                        })
                        && item
                            .as_ref()
                            .is_none_or(|predicate| items().any(|item| predicate.matches(item)))
                }
                CriterionConditions::FishingRodHooked(predicate) => items().any(|item| {
                    predicate.matches(item.item.registry_key, u32::from(item.item_count), &[])
                }),
                _ => false,
            },
        );
    }

    pub(crate) fn trigger_target_hit(&self, projectile: &dyn EntityBase, signal: u8) {
        self.trigger_criterion_event("minecraft:target_hit", |condition| match condition {
            CriterionConditions::TargetImpact {
                signal: expected,
                projectile: predicate,
            } => {
                expected
                    .as_ref()
                    .is_none_or(|bounds| bounds.matches(i64::from(signal)))
                    && predicate.as_ref().is_none_or(|condition| {
                        predicate::matches_event_entity(condition, self, projectile)
                    })
            }
            CriterionConditions::TargetHit(predicate) => {
                let delta = projectile.get_entity().pos.load() - self.position();
                predicate.matches(i32::from(signal), Some(delta.x.hypot(delta.z)))
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_durability_change(
        &self,
        stack: &pumpkin_data::item_stack::ItemStack,
        new_damage: i32,
    ) {
        self.trigger_criterion_event("minecraft:item_durability_changed", |condition| {
            match condition {
                CriterionConditions::DurabilityChange {
                    item,
                    durability,
                    delta,
                } => {
                    item.as_ref()
                        .is_none_or(|predicate| predicate.matches(stack))
                        && durability.as_ref().is_none_or(|bounds| {
                            bounds.matches(i64::from(
                                stack.get_max_damage().unwrap_or(0).wrapping_sub(new_damage),
                            ))
                        })
                        && delta.as_ref().is_none_or(|bounds| {
                            bounds.matches(i64::from(stack.get_damage().wrapping_sub(new_damage)))
                        })
                }
                CriterionConditions::ItemDurabilityChanged { item, vehicle_type } => {
                    item.matches(stack.item.registry_key, u32::from(stack.item_count), &[])
                        && vehicle_type.as_ref().is_none_or(|expected| {
                            self.get_entity().get_vehicle().is_some_and(|vehicle| {
                                expected.matches(
                                    pumpkin_data::tag::RegistryKey::EntityType,
                                    vehicle.get_entity().entity_type.resource_name,
                                )
                            })
                        })
                }
                _ => false,
            }
        });
    }

    pub(crate) fn trigger_destroyed_bee_nest(
        &self,
        state: pumpkin_data::BlockStateId,
        tool: &pumpkin_data::item_stack::ItemStack,
        occupants: usize,
    ) {
        let block = state.to_block();
        let occupants = i64::try_from(occupants).unwrap_or(i64::MAX);
        self.trigger_criterion_event(
            "minecraft:bee_nest_destroyed",
            |condition| match condition {
                CriterionConditions::DestroyedBeeNest {
                    blocks,
                    properties,
                    item,
                    occupants: expected,
                } => {
                    blocks.as_ref().is_none_or(|blocks| {
                        blocks.matches(pumpkin_data::tag::RegistryKey::Block, block.name)
                    }) && predicate::matches_block_properties(block, state, properties)
                        && item
                            .as_ref()
                            .is_none_or(|predicate| predicate.matches(tool))
                        && expected
                            .as_ref()
                            .is_none_or(|bounds| bounds.matches(occupants))
                }
                CriterionConditions::BeeNestDestroyed {
                    block: expected,
                    item,
                    num_bees_inside,
                } => {
                    expected
                        .as_ref()
                        .is_none_or(|expected| predicate::matches_id(expected, block.name))
                        && item.as_ref().is_none_or(|predicate| {
                            let enchantments = tool
                                .get_data_component::<pumpkin_data::data_component_impl::EnchantmentsImpl>();
                            let enchantments: Vec<_> = enchantments.as_ref().map_or_else(Vec::new, |enchantments| {
                                enchantments.enchantment.iter().filter_map(|(enchantment, level)| {
                                    u32::try_from(*level).ok().map(|level| (enchantment.name, level))
                                }).collect()
                            });
                            predicate.matches(
                                tool.item.registry_key,
                                u32::from(tool.item_count),
                                &enchantments,
                            )
                        })
                        && num_bees_inside.as_ref().is_none_or(|required| required.matches(occupants))
                }
                _ => false,
            },
        );
    }

    pub(crate) fn trigger_entity_item_event(
        &self,
        trigger: &str,
        subject: &dyn EntityBase,
        stack: &pumpkin_data::item_stack::ItemStack,
    ) {
        self.trigger_criterion_event(trigger, |condition| match condition {
            CriterionConditions::EntityItemEvent { entity, item } => {
                item.as_ref()
                    .is_none_or(|predicate| predicate.matches(stack))
                    && entity.as_ref().is_none_or(|predicate| {
                        predicate::matches_event_entity(predicate, self, subject)
                    })
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_summoned_entity(&self, entity: &dyn EntityBase) {
        self.trigger_criterion_event("minecraft:summoned_entity", |condition| match condition {
            CriterionConditions::EntitySummon(predicate) => {
                predicate::matches_event_entity(predicate, self, entity)
            }
            CriterionConditions::SummonedEntity(predicate) => {
                predicate.matches(entity.get_entity().entity_type.resource_name, None, None)
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_recipe_unlocked(&self, recipe: &str) {
        self.trigger_criterion_event("minecraft:recipe_unlocked", |condition| {
            matches!(condition, CriterionConditions::RecipeUnlocked(predicate) if predicate.matches(recipe))
        });
    }

    pub(crate) fn trigger_recipe_craft(
        &self,
        trigger: &str,
        recipe_id: &str,
        inputs: &[pumpkin_data::item_stack::ItemStack],
    ) {
        self.trigger_criterion_event(trigger, |condition| match condition {
            CriterionConditions::RecipeCraft {
                recipes,
                ingredients,
            } => {
                if !recipes.matches_identifier(recipe_id) {
                    return false;
                }
                let mut remaining: Vec<_> = inputs.iter().collect();
                ingredients.iter().all(|predicate| {
                    let Some(index) = remaining.iter().position(|stack| predicate.matches(stack))
                    else {
                        return false;
                    };
                    remaining.remove(index);
                    true
                })
            }
            CriterionConditions::RecipeCrafted(predicate) => predicate.matches(recipe_id),
            CriterionConditions::CrafterRecipeCrafted(expected) => {
                predicate::matches_id(expected, recipe_id)
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_travel(
        &self,
        trigger: &str,
        start: pumpkin_util::math::vector3::Vector3<f64>,
        elapsed: Option<i32>,
    ) {
        self.trigger_travel_with_cause(trigger, start, elapsed, None);
    }

    pub(crate) fn trigger_travel_with_cause(
        &self,
        trigger: &str,
        start: pumpkin_util::math::vector3::Vector3<f64>,
        elapsed: Option<i32>,
        cause: Option<&dyn EntityBase>,
    ) {
        let delta = self.position() - start;
        self.trigger_criterion_event(trigger, |condition| match condition {
            CriterionConditions::TravelDistance {
                start_position,
                distance,
                duration,
                cause: expected_cause,
            } => {
                start_position.as_ref().is_none_or(|predicate| {
                    predicate::matches_location(
                        predicate,
                        &self.world(),
                        [start.x, start.y, start.z],
                    )
                }) && distance.as_ref().is_none_or(|bounds| {
                    predicate::matches_distance(bounds, [delta.x, delta.y, delta.z])
                }) && duration.as_ref().is_none_or(|bounds| {
                    elapsed.is_some_and(|elapsed| bounds.matches(i64::from(elapsed)))
                }) && expected_cause.as_ref().is_none_or(|predicate| {
                    cause.is_some_and(|cause| {
                        predicate::matches_event_entity(predicate, self, cause)
                    })
                })
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_stack_event(&self, trigger: &str, stack: &ItemStack) {
        self.trigger_criterion_event(trigger, |condition| {
            matches!(condition, CriterionConditions::StackEvent(item)
                if item.as_ref().is_none_or(|predicate| predicate.matches(stack)))
        });
    }

    pub(crate) fn trigger_enchanted_item(&self, stack: Option<&ItemStack>, levels: i32) {
        self.trigger_criterion_event("minecraft:enchanted_item", |conditions| {
            matches!(conditions, CriterionConditions::EnchantedStack { item, levels: bounds }
                if bounds.as_ref().is_none_or(|bounds| bounds.matches(i64::from(levels)))
                    && item.as_ref().is_none_or(|item| stack.is_some_and(|stack| item.matches(stack))))
        });
    }

    pub(crate) fn trigger_brewed_potion(
        &self,
        potion: &pumpkin_data::data_component_impl::PotionContentsImpl,
    ) {
        self.trigger_criterion_event("minecraft:brewed_potion", |conditions| {
            matches!(conditions, CriterionConditions::BrewedPotionContents(expected)
                if expected.as_ref().is_none_or(|expected| expected.matches(potion)))
        });
    }

    pub(crate) fn inventory_advancement_snapshot(
        inventory: &pumpkin_inventory::player::player_inventory::PlayerInventory,
    ) -> Vec<ItemStack> {
        let main = inventory
            .main_inventory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let equipment = inventory
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let equipment_slots = [
            EquipmentSlot::FEET,
            EquipmentSlot::LEGS,
            EquipmentSlot::CHEST,
            EquipmentSlot::HEAD,
            EquipmentSlot::OFF_HAND,
        ];
        main.iter()
            .cloned()
            .chain(equipment_slots.iter().map(|slot| equipment.get(slot)))
            .collect()
    }

    pub(crate) fn trigger_inventory_changed(&self, changed: &[ItemStack], inventory: &[ItemStack]) {
        let empty = inventory.iter().filter(|stack| stack.is_empty()).count() as i64;
        let full = inventory
            .iter()
            .filter(|stack| !stack.is_empty() && stack.item_count >= stack.get_max_stack_size())
            .count() as i64;
        let occupied = inventory.len() as i64 - empty;
        for stack in changed {
            self.trigger_criterion_event("minecraft:inventory_changed", |condition| {
                let CriterionConditions::InventoryStackEvent { slots, items } = condition else {
                    return false;
                };
                if !slots.as_ref().is_none_or(|slots| {
                    slots
                        .empty
                        .as_ref()
                        .is_none_or(|bounds| bounds.matches(empty))
                        && slots
                            .full
                            .as_ref()
                            .is_none_or(|bounds| bounds.matches(full))
                        && slots
                            .occupied
                            .as_ref()
                            .is_none_or(|bounds| bounds.matches(occupied))
                }) {
                    return false;
                }
                match items.as_slice() {
                    [item] => !stack.is_empty() && item.matches(stack),
                    items => {
                        let mut remaining = items.to_vec();
                        for stack in inventory.iter().filter(|stack| !stack.is_empty()) {
                            remaining.retain(|item| !item.matches(stack));
                            if remaining.is_empty() {
                                break;
                            }
                        }
                        remaining.is_empty()
                    }
                }
            });
        }
    }

    pub(crate) fn trigger_killed_by_entity(
        &self,
        killer: &dyn EntityBase,
        direct: Option<&dyn EntityBase>,
        kind: DamageType,
    ) {
        let event = predicate::DamageEventContext {
            kind,
            direct,
            cause: Some(killer),
            dealt: 0.0,
            taken: 0.0,
            blocked: false,
        };
        let world = self.world();
        let origin = self.position();
        self.trigger_criterion_event("minecraft:entity_killed_player", |condition| {
            matches!(condition, CriterionConditions::KilledByEntity { entity, killing_blow }
                if entity.as_ref().is_none_or(|entity| predicate::matches_event_entity(entity, self, killer))
                    && killing_blow.as_ref().is_none_or(|blow| event.matches_source(blow, &world, origin)))
        });
    }

    pub(crate) fn trigger_killed_entity(
        &self,
        victim: &dyn EntityBase,
        source: predicate::DamageEventContext<'_>,
    ) {
        let world = self.world();
        let origin = self.position();
        self.trigger_criterion_event("minecraft:kill_mob_near_sculk_catalyst", |condition| {
            matches!(condition, CriterionConditions::KilledByEntity { entity, killing_blow }
                if entity.as_ref().is_none_or(|entity| predicate::matches_event_entity(entity, self, victim))
                    && killing_blow.as_ref().is_none_or(|blow| source.matches_source(blow, &world, origin)))
        });
    }

    pub(crate) fn trigger_kill_mob_near_sculk_catalyst(&self, victim: &dyn EntityBase) {
        let world = self.world();
        let living = victim.get_living_entity();
        let last_damage =
            living.and_then(crate::entity::living::LivingEntity::get_last_damage_source);
        let direct = living
            .and_then(crate::entity::living::LivingEntity::get_last_damage_direct_entity)
            .and_then(|entity_id| world.get_entity_by_id(entity_id));
        let cause = last_damage.and_then(|(_, entity_id)| world.get_entity_by_id(entity_id));
        let source = last_damage.map_or(
            predicate::DamageEventContext {
                kind: DamageType::PLAYER_ATTACK,
                direct: Some(self),
                cause: Some(self),
                dealt: 0.0,
                taken: 0.0,
                blocked: false,
            },
            |(kind, _)| predicate::DamageEventContext {
                kind,
                direct: direct.as_deref(),
                cause: cause.as_deref(),
                dealt: 0.0,
                taken: 0.0,
                blocked: false,
            },
        );
        self.trigger_killed_entity(victim, source);
    }

    pub(crate) fn trigger_voluntary_exile(&self) {
        self.trigger_criterion_event("minecraft:voluntary_exile", |condition| {
            matches!(condition, CriterionConditions::VoluntaryExile)
        });
    }

    pub(crate) fn trigger_damage_event(
        &self,
        trigger: &str,
        victim: &dyn EntityBase,
        event: &predicate::DamageEventContext<'_>,
    ) {
        self.trigger_criterion_event(trigger, |condition| match condition {
            CriterionConditions::DamageEvent { damage, entity } => {
                damage
                    .as_ref()
                    .is_none_or(|predicate| event.matches(predicate, self))
                    && entity.as_ref().is_none_or(|predicate| {
                        predicate::matches_event_entity(predicate, self, victim)
                    })
            }
            CriterionConditions::PlayerHurtEntity(predicate)
            | CriterionConditions::EntityHurtPlayer(predicate) => predicate.matches_with_damage(
                event.blocked,
                event
                    .kind
                    .has_tag(&pumpkin_data::tag::DamageType::MINECRAFT_IS_PROJECTILE),
                event
                    .kind
                    .has_tag(&pumpkin_data::tag::DamageType::MINECRAFT_MACE_SMASH),
                Some(f64::from(event.dealt)),
                Some(f64::from(event.taken)),
                event
                    .direct
                    .map(|direct| direct.get_entity().entity_type.resource_name),
            ),
            _ => false,
        });
    }

    pub(crate) fn trigger_channeled_lightning(&self, victims: &[std::sync::Arc<dyn EntityBase>]) {
        self.trigger_criterion_event(
            "minecraft:channeled_lightning",
            |condition| match condition {
                CriterionConditions::ChanneledLightningVictims(expected) => {
                    expected.iter().all(|predicate| {
                        victims.iter().any(|victim| {
                            predicate::matches_event_entity(predicate, self, victim.as_ref())
                        })
                    })
                }
                _ => false,
            },
        );
    }

    pub(crate) fn trigger_lightning_strike(
        &self,
        bolt: &crate::entity::lightning::LightningBoltEntity,
        bystanders: &[std::sync::Arc<dyn EntityBase>],
    ) {
        self.trigger_criterion_event("minecraft:lightning_strike", |condition| match condition {
            CriterionConditions::LightningStrikeContext {
                lightning,
                bystander,
            } => {
                lightning
                    .as_ref()
                    .is_none_or(|predicate| predicate::matches_event_entity(predicate, self, bolt))
                    && bystander.as_ref().is_none_or(|predicate| {
                        bystanders.iter().any(|bystander| {
                            predicate::matches_event_entity(predicate, self, bystander.as_ref())
                        })
                    })
            }
            _ => false,
        });
    }

    pub(crate) fn trigger_arrow_kills(
        &self,
        victims: &[(
            std::sync::Arc<dyn EntityBase>,
            Option<crate::world::loot::EntityPredicateSnapshot>,
        )],
        weapon: Option<&pumpkin_data::item_stack::ItemStack>,
    ) {
        self.trigger_criterion_event("minecraft:killed_by_arrow", |condition| match condition {
            CriterionConditions::ArrowKills {
                victims: required,
                unique_types,
                weapon: expected_weapon,
            } => {
                if !expected_weapon
                    .as_ref()
                    .is_none_or(|predicate| weapon.is_some_and(|weapon| predicate.matches(weapon)))
                {
                    return false;
                }
                let mut unmatched: Vec<_> = victims.iter().collect();
                for predicate in required {
                    let Some(index) = unmatched.iter().position(|(victim, snapshot)| {
                        predicate::matches_event_entity_at(
                            predicate,
                            self,
                            victim.as_ref(),
                            self.position(),
                            snapshot.as_ref(),
                        )
                    }) else {
                        return false;
                    };
                    unmatched.remove(index);
                }
                unique_types.as_ref().is_none_or(|bounds| {
                    let count = victims
                        .iter()
                        .map(|(victim, _)| victim.get_entity().entity_type.id)
                        .collect::<rustc_hash::FxHashSet<_>>()
                        .len();
                    i64::try_from(count).is_ok_and(|count| bounds.matches(count))
                })
            }
            CriterionConditions::KilledByArrow => true,
            _ => false,
        });
    }

    pub(crate) fn trigger_changed_dimension(&self, from: Option<&str>, to: &str) {
        self.trigger_criterion_event("minecraft:changed_dimension", |condition| {
            matches!(condition, CriterionConditions::ChangedDimension(predicate)
                if predicate.matches(from, to))
        });
    }

    /// Evaluates any active criteria listeners for the given trigger type against the provided predicate.
    pub fn trigger_criterion_event(
        &self,
        trigger_type: &str,
        predicate_matcher: impl Fn(&CriterionConditions) -> bool,
    ) {
        let adv = self
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::evaluate_criteria(adv, trigger_type, predicate_matcher);
    }

    fn evaluate_criteria(
        adv: std::sync::MutexGuard<'_, PlayerAdvancement>,
        trigger_type: &str,
        predicate_matcher: impl Fn(&CriterionConditions) -> bool,
    ) {
        let Some(listeners) = adv
            .active_listeners
            .get(trigger_type)
            .filter(|listeners| !listeners.is_empty())
        else {
            return;
        };
        let Some(player) = adv.player.upgrade() else {
            return;
        };
        let listeners = listeners.clone();
        let definitions = adv.definitions.clone();
        drop(adv);

        let snapshot =
            crate::entity::predicate::execution::PredicateSnapshotGuard::enter(definitions.clone());
        let matched: Vec<_> = listeners
            .iter()
            .filter(|listener| {
                listener.conditions.is_supported()
                    && predicate_matcher(listener.conditions.trigger_conditions())
                    && listener.conditions.matches_player(&player)
            })
            .cloned()
            .collect();
        drop(snapshot);
        drop(listeners);
        if matched.is_empty() {
            return;
        }

        let awards: Vec<_> = {
            let mut adv = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !std::sync::Arc::ptr_eq(&adv.definitions, &definitions) {
                return;
            }
            matched
                .into_iter()
                .map(|listener| {
                    let award = adv.award_definition(&listener.advancement, &listener.criterion);
                    (listener, award)
                })
                .collect()
        };
        for (listener, award) in awards {
            PlayerAdvancement::finish_definition_award(&player, &listener.advancement, &award);
        }
    }

    /// Evaluates `minecraft:effects_changed` against the player's current effects and source.
    pub fn trigger_effects_changed(&self, source: Option<&dyn EntityBase>) {
        let effects = self.get_active_effects();
        let origin = self.position();

        self.trigger_criterion_event("minecraft:effects_changed", |cond| match cond {
            CriterionConditions::EffectsChangeContext {
                effects: expected,
                source: expected_source,
            } => {
                expected.matches(&effects)
                    && expected_source.as_ref().is_none_or(|expected| {
                        source.is_some_and(|source| {
                            predicate::matches_event_entity(expected, self, source)
                        })
                    })
            }
            CriterionConditions::EffectsChanged {
                effects: expected,
                source: expected_source,
            } => {
                expected.matches(&effects)
                    && expected_source.as_ref().is_none_or(|expected_source| {
                        source.is_some_and(|source| expected_source.matches_entity(source, origin))
                    })
            }
            _ => false,
        });
    }

    pub(in crate::entity) fn begin_kill_credit(
        &self,
    ) -> Option<tokio::sync::RwLockReadGuard<'_, crate::entity::player::PendingKills>> {
        let pending = self.pending_kills.try_read().ok()?;
        (!self.living_entity.entity.is_removed()).then_some(pending)
    }

    pub(in crate::entity) fn credit_kill(
        &self,
        pending: &crate::entity::player::PendingKills,
        mut trigger: AdvancementTrigger,
    ) {
        if let Some(adv) = self.try_kill_advancements() {
            self.award_kill(adv, trigger);
        } else {
            if let AdvancementTrigger::PlayerKilledEntity {
                victim: Some(victim),
                victim_snapshot,
                ..
            } = &mut trigger
                && victim_snapshot.is_none()
            {
                *victim_snapshot =
                    crate::world::loot::EntityPredicateSnapshot::capture(victim.as_ref())
                        .map(std::sync::Arc::new);
            }
            pending.push(trigger);
        }
    }

    fn try_kill_advancements(&self) -> Option<std::sync::MutexGuard<'_, PlayerAdvancement>> {
        match self.advancements.try_lock() {
            Ok(adv) => Some(adv),
            Err(std::sync::TryLockError::Poisoned(err)) => Some(err.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    pub(in crate::entity::player) fn retry_pending_kills(&self) {
        let Ok(pending) = self.pending_kills.try_read() else {
            return;
        };
        for _ in 0..pending.len() {
            let Some(adv) = self.try_kill_advancements() else {
                break;
            };
            if let Some(trigger) = pending.pop() {
                self.award_kill(adv, trigger);
            }
        }
    }

    pub(in crate::entity::player) fn award_kill(
        &self,
        adv: std::sync::MutexGuard<'_, PlayerAdvancement>,
        trigger: AdvancementTrigger,
    ) {
        match trigger {
            AdvancementTrigger::TwoBirdsOneArrow | AdvancementTrigger::Arbalistic => {
                Self::evaluate_criteria(adv, "minecraft:killed_by_arrow", |cond| {
                    matches!(cond, CriterionConditions::KilledByArrow)
                });
            }

            AdvancementTrigger::PlayerKilledEntity {
                origin,
                entity_type_resource,
                horizontal_distance,
                absolute_distance,
                damage_type,
                direct_entity_type,
                victim,
                victim_snapshot,
                direct_entity,
                cause_entity,
            } => {
                let world = self.world();
                let event = predicate::DamageEventContext {
                    kind: damage_type,
                    direct: direct_entity.as_deref(),
                    cause: cause_entity.as_deref(),
                    dealt: 0.0,
                    taken: 0.0,
                    blocked: false,
                };
                Self::evaluate_criteria(adv, "minecraft:player_killed_entity", |cond| match cond {
                    CriterionConditions::KilledByEntity {
                        entity,
                        killing_blow,
                    } => {
                        entity.as_ref().is_none_or(|entity| {
                            victim.as_ref().is_some_and(|victim| {
                                predicate::matches_event_entity_at(
                                    entity,
                                    self,
                                    victim.as_ref(),
                                    origin,
                                    victim_snapshot.as_deref(),
                                )
                            })
                        }) && killing_blow
                            .as_ref()
                            .is_none_or(|blow| event.matches_source(blow, &world, origin))
                    }
                    CriterionConditions::PlayerKilledEntity(pred) => {
                        let entity_matches = pred.entity().is_none_or(|entity| {
                            victim.as_ref().map_or_else(
                                || {
                                    pred.matches(
                                        &entity_type_resource,
                                        horizontal_distance,
                                        absolute_distance,
                                        damage_type,
                                        direct_entity_type,
                                    )
                                },
                                |victim| {
                                    predicate::matches_entity_predicate_at(
                                        entity,
                                        victim.as_ref(),
                                        origin,
                                        victim_snapshot.as_deref(),
                                    )
                                },
                            )
                        });
                        entity_matches && pred.matches_damage(damage_type, direct_entity_type)
                    }
                    _ => false,
                });
            }
            _ => (),
        }
    }

    /// Evaluates data-driven advancement triggers for the player.
    #[expect(
        clippy::too_many_lines,
        reason = "dispatching all advancement triggers"
    )]
    pub fn trigger_advancement(&self, trigger: AdvancementTrigger) {
        match trigger {
            AdvancementTrigger::Location => {
                let pos = self.position();
                let block_pos = BlockPos::new(
                    pos.x.floor() as i32,
                    pos.y.floor() as i32,
                    pos.z.floor() as i32,
                );
                let world = self.world();
                let biome = world.get_biome(&block_pos).registry_id;
                let dimension = world.dimension.minecraft_name;
                let step_pos = BlockPos::new(block_pos.0.x, block_pos.0.y - 1, block_pos.0.z);
                let step_block = Some(
                    pumpkin_data::Block::from_state_id(world.get_block_state(&step_pos).id).name,
                );
                let current_block =
                    pumpkin_data::Block::from_state_id(world.get_block_state(&block_pos).id).name;
                let stepping_block = if current_block == "powder_snow" {
                    Some("powder_snow")
                } else {
                    step_block
                };
                let feet_item = self
                    .living_entity
                    .entity_equipment
                    .try_lock()
                    .ok()
                    .and_then(|guard| {
                        guard
                            .equipment
                            .get(&pumpkin_data::data_component_impl::EquipmentSlot::FEET)
                            .filter(|stack| !stack.is_empty())
                            .map(|stack| stack.item.registry_key.to_string())
                    });

                self.trigger_criterion_event("minecraft:location", |cond| match cond {
                    CriterionConditions::Location(pred) => pred.matches_with_structure(
                        (pos.x, pos.y, pos.z),
                        Some(biome),
                        Some(dimension),
                        step_block,
                        None,
                        None,
                        stepping_block,
                        feet_item.as_deref(),
                        |structures| {
                            world.level.has_saved_structure_piece(&block_pos, |id| {
                                structures.matches_identifier(id)
                            })
                        },
                    ),
                    _ => false,
                });
            }

            AdvancementTrigger::PlayerKilledEntity { .. }
            | AdvancementTrigger::TwoBirdsOneArrow
            | AdvancementTrigger::Arbalistic => {
                if let Some(pending) = self.begin_kill_credit() {
                    self.credit_kill(&pending, trigger);
                }
            }

            AdvancementTrigger::EnterDimension { dimension } => {
                self.trigger_changed_dimension(None, &dimension);
            }

            AdvancementTrigger::SleptInBed => {
                self.trigger_criterion_event("minecraft:slept_in_bed", |_cond| true);
            }

            AdvancementTrigger::PlacedBlock { block_id } => {
                self.trigger_criterion_event("minecraft:placed_block", |cond| match cond {
                    CriterionConditions::PlacedBlock(pred) => pred.matches(&block_id, None),
                    _ => false,
                });
            }

            AdvancementTrigger::FishedItem { item_id } => {
                self.trigger_criterion_event("minecraft:fishing_rod_hooked", |cond| match cond {
                    CriterionConditions::FishingRodHooked(pred) => pred.matches(&item_id, 1, &[]),
                    _ => false,
                });
            }

            AdvancementTrigger::BredAnimal { parent_type } => {
                self.trigger_criterion_event("minecraft:bred_animals", |cond| match cond {
                    CriterionConditions::BredAnimals(pred) => pred.matches(&parent_type),
                    CriterionConditions::BreedEntities {
                        parent: None,
                        partner: None,
                        child: None,
                    } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::PlayerHurtEntity {
                is_blocked,
                is_projectile,
                is_mace_smash,
                damage,
                direct_entity_type,
            } => {
                self.trigger_criterion_event("minecraft:player_hurt_entity", |cond| match cond {
                    CriterionConditions::PlayerHurtEntity(pred) => pred.matches_with_context(
                        is_blocked,
                        is_projectile,
                        is_mace_smash,
                        Some(damage),
                        direct_entity_type.as_deref(),
                    ),
                    _ => false,
                });
            }

            AdvancementTrigger::Bullseye => {
                self.trigger_criterion_event("minecraft:target_hit", |cond| match cond {
                    CriterionConditions::TargetHit(pred) => pred.matches(15, Some(30.0)),
                    _ => false,
                });
            }

            AdvancementTrigger::CuredZombieVillager => {
                self.trigger_criterion_event("minecraft:cured_zombie_villager", |_cond| true);
            }

            AdvancementTrigger::TradedWithVillager => {
                self.trigger_criterion_event("minecraft:villager_trade", |_cond| true);
            }

            AdvancementTrigger::AllayDropItemOnBlock { block_id, item_id } => {
                self.trigger_criterion_event(
                    "minecraft:allay_drop_item_on_block",
                    |cond| match cond {
                        CriterionConditions::AllayDropItemOnBlock(pred) => {
                            pred.matches(&block_id, &item_id, None, None, None)
                        }
                        _ => false,
                    },
                );
            }

            AdvancementTrigger::ThrownItemPickedUpByPlayer { thrower_type } => {
                self.trigger_criterion_event("minecraft:thrown_item_picked_up_by_player", |cond| {
                    match cond {
                        CriterionConditions::ThrownItemPickedUpByPlayer(pred) => {
                            pred.matches(&thrower_type, None, None)
                        }
                        _ => false,
                    }
                });
            }

            AdvancementTrigger::ItemUsedOnBlock {
                block_id,
                item_id,
                state,
                smokey,
                biome,
            } => {
                self.trigger_criterion_event("minecraft:item_used_on_block", |cond| match cond {
                    CriterionConditions::ItemUsedOnBlock(pred) => pred.matches(
                        &block_id,
                        &item_id,
                        state.as_ref().map(|(k, v)| (k.as_str(), v.as_str())),
                        smokey,
                        biome.as_deref(),
                    ),
                    _ => false,
                });
            }

            AdvancementTrigger::TameAnimal { entity_type } => {
                self.trigger_criterion_event("minecraft:tame_animal", |cond| match cond {
                    CriterionConditions::TameAnimal(pred) => pred.matches(&entity_type, None, None),
                    _ => false,
                });
            }

            AdvancementTrigger::UsingItem {
                item_id,
                looking_at,
            } => {
                self.trigger_criterion_event("minecraft:using_item", |cond| match cond {
                    CriterionConditions::UsingItem {
                        item,
                        looking_at: exp_look,
                    } => {
                        if !item.matches(&item_id, 1, &[]) {
                            return false;
                        }
                        if let Some(expected) = exp_look {
                            let Some(actual) = looking_at.as_deref() else {
                                return false;
                            };
                            if !expected.matches(pumpkin_data::tag::RegistryKey::EntityType, actual)
                            {
                                return false;
                            }
                        }
                        true
                    }
                    _ => false,
                });
            }

            AdvancementTrigger::ConstructBeacon { level } => {
                self.trigger_criterion_event("minecraft:construct_beacon", |cond| match cond {
                    CriterionConditions::ConstructBeacon(pred) => pred.matches(level),
                    _ => false,
                });
            }

            AdvancementTrigger::PlayerGeneratesContainerLoot { loot_table_id } => {
                self.trigger_criterion_event("minecraft:player_generates_container_loot", |cond| {
                    match cond {
                        CriterionConditions::PlayerGeneratesContainerLoot(lt) => {
                            lt.matches_identifier(&loot_table_id)
                        }
                        _ => false,
                    }
                });
            }

            AdvancementTrigger::EnchantedItem { levels } => {
                self.trigger_enchanted_item(None, levels);
            }

            AdvancementTrigger::ItemDurabilityChanged {
                item_id,
                vehicle_type,
            } => {
                self.trigger_criterion_event(
                    "minecraft:item_durability_changed",
                    |cond| match cond {
                        CriterionConditions::ItemDurabilityChanged {
                            item,
                            vehicle_type: exp_vt,
                        } => {
                            if !item.matches(&item_id, 1, &[]) {
                                return false;
                            }
                            if let Some(expected) = exp_vt {
                                let Some(actual) = vehicle_type.as_deref() else {
                                    return false;
                                };
                                if !expected
                                    .matches(pumpkin_data::tag::RegistryKey::EntityType, actual)
                                {
                                    return false;
                                }
                            }
                            true
                        }
                        _ => false,
                    },
                );
            }

            AdvancementTrigger::Levitation { distance_y } => {
                self.trigger_criterion_event("minecraft:levitation", |cond| match cond {
                    CriterionConditions::Levitation {
                        distance_y: Some(bounds),
                    } => bounds.matches(distance_y),
                    CriterionConditions::Levitation { distance_y: None } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::FallFromHeight { distance_y, .. } => {
                self.trigger_criterion_event("minecraft:fall_from_height", |cond| match cond {
                    CriterionConditions::FallFromHeight {
                        distance_y: Some(bounds),
                    } => bounds.matches(distance_y),
                    CriterionConditions::FallFromHeight { distance_y: None } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::FallAfterExplosion { distance_y, cause } => {
                self.trigger_criterion_event("minecraft:fall_after_explosion", |cond| match cond {
                    CriterionConditions::FallAfterExplosion {
                        distance_y: Some(bounds),
                        cause_entity,
                    } => {
                        bounds.matches(distance_y)
                            && cause_entity
                                .as_ref()
                                .is_none_or(|c| predicate::matches_id(c, &cause))
                    }
                    CriterionConditions::FallAfterExplosion {
                        distance_y: None,
                        cause_entity,
                    } => cause_entity
                        .as_ref()
                        .is_none_or(|c| predicate::matches_id(c, &cause)),
                    _ => false,
                });
            }

            AdvancementTrigger::NetherTravel {
                distance_horizontal,
            } => {
                self.trigger_criterion_event("minecraft:nether_travel", |cond| match cond {
                    CriterionConditions::NetherTravel {
                        distance_horizontal: Some(bounds),
                    } => bounds.matches(distance_horizontal),
                    CriterionConditions::NetherTravel {
                        distance_horizontal: None,
                    } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::RideEntityInLava {
                distance_horizontal,
                dimension,
                vehicle_type,
            } => {
                self.trigger_criterion_event("minecraft:ride_entity_in_lava", |cond| match cond {
                    CriterionConditions::RideEntityInLava {
                        distance_horizontal: exp_d,
                        dimension: exp_dim,
                        vehicle_type: exp_vt,
                    } => {
                        if let Some(d) = exp_d
                            && !d.matches(distance_horizontal)
                        {
                            return false;
                        }
                        if let Some(dim) = exp_dim
                            && !predicate::matches_id(dim, &dimension)
                        {
                            return false;
                        }
                        if let Some(vt) = exp_vt {
                            let Some(actual) = vehicle_type.as_deref() else {
                                return false;
                            };
                            if !vt.matches(pumpkin_data::tag::RegistryKey::EntityType, actual) {
                                return false;
                            }
                        }
                        true
                    }
                    _ => false,
                });
            }

            AdvancementTrigger::AvoidVibration => {
                self.trigger_criterion_event("minecraft:avoid_vibration", |_cond| true);
            }

            AdvancementTrigger::BeeNestDestroyed {
                block_id,
                tool,
                num_bees_inside,
            } => {
                let enchants: Vec<(&str, u32)> = tool
                    .get_data_component::<pumpkin_data::data_component_impl::EnchantmentsImpl>()
                    .map_or_else(Vec::new, |e| {
                        e.enchantment
                            .iter()
                            .filter_map(|(ench, lvl)| {
                                u32::try_from(*lvl).ok().map(|l| (ench.name, l))
                            })
                            .collect()
                    });
                self.trigger_criterion_event("minecraft:bee_nest_destroyed", |cond| match cond {
                    CriterionConditions::BeeNestDestroyed {
                        block,
                        item,
                        num_bees_inside: req_bees,
                    } => {
                        block
                            .as_ref()
                            .is_none_or(|b| predicate::matches_id(b, &block_id))
                            && item.as_ref().is_none_or(|pred| {
                                pred.matches(
                                    tool.item.registry_key,
                                    u32::from(tool.item_count),
                                    &enchants,
                                )
                            })
                            && req_bees
                                .as_ref()
                                .is_none_or(|r| r.matches(i64::from(num_bees_inside)))
                    }
                    _ => false,
                });
            }

            AdvancementTrigger::ChanneledLightning { victim_type } => {
                self.trigger_criterion_event("minecraft:channeled_lightning", |cond| match cond {
                    CriterionConditions::ChanneledLightning { victim_type: req } => req
                        .as_ref()
                        .is_none_or(|r| predicate::matches_id(r, &victim_type)),
                    _ => false,
                });
            }

            AdvancementTrigger::LightningStrike {
                bystander_type,
                blocks_set_on_fire,
                distance,
            } => {
                self.trigger_criterion_event("minecraft:lightning_strike", |cond| match cond {
                    CriterionConditions::LightningStrike {
                        bystander_type: req_b,
                        blocks_set_on_fire: req_fire,
                        distance_max,
                    } => {
                        if let Some(r) = req_b {
                            let Some(b) = bystander_type.as_deref() else {
                                return false;
                            };
                            if !predicate::matches_id(r, b) {
                                return false;
                            }
                        }
                        if let Some(f) = req_fire
                            && blocks_set_on_fire != *f
                        {
                            return false;
                        }
                        if let Some(max_d) = distance_max
                            && distance > *max_d
                        {
                            return false;
                        }
                        true
                    }
                    _ => false,
                });
            }

            AdvancementTrigger::HeroOfTheVillage => {
                self.trigger_criterion_event("minecraft:hero_of_the_village", |_cond| true);
            }

            AdvancementTrigger::ThrownItemPickedUpByEntity {
                entity_type,
                item_id,
                is_baby,
                player_wearing_safe_armor,
            } => {
                self.trigger_criterion_event("minecraft:thrown_item_picked_up_by_entity", |cond| {
                    match cond {
                        CriterionConditions::ThrownItemPickedUpByEntity {
                            entity,
                            item,
                            player,
                        } => {
                            if let Some(e) = entity
                                && !e.matches(&entity_type, None, Some(is_baby))
                            {
                                return false;
                            }
                            if let Some(i) = item
                                && !i.matches(&item_id, 1, &[])
                            {
                                return false;
                            }
                            if let Some(p) = player
                                && p.disallows_safe_armor()
                                && player_wearing_safe_armor
                            {
                                return false;
                            }
                            true
                        }
                        _ => false,
                    }
                });
            }

            AdvancementTrigger::PlayerShearedEquipment {
                entity_type,
                item_id,
            } => {
                self.trigger_criterion_event(
                    "minecraft:player_sheared_equipment",
                    |cond| match cond {
                        CriterionConditions::PlayerShearedEquipment { entity, item } => {
                            entity
                                .as_ref()
                                .is_none_or(|e| e.matches(&entity_type, None, None))
                                && item.as_ref().is_none_or(|i| i.matches(&item_id, 1, &[]))
                        }
                        _ => false,
                    },
                );
            }

            AdvancementTrigger::StartedRiding {
                vehicle_type,
                passenger_type,
            } => {
                self.trigger_criterion_event("minecraft:started_riding", |cond| match cond {
                    CriterionConditions::StartedRiding(Some(pred)) => {
                        pred.matches_riding(vehicle_type.as_deref(), passenger_type.as_deref())
                    }
                    CriterionConditions::StartedRiding(None) => true,
                    _ => false,
                });
            }

            AdvancementTrigger::SummonedEntity { entity_type } => {
                self.trigger_criterion_event("minecraft:summoned_entity", |cond| match cond {
                    CriterionConditions::SummonedEntity(pred) => {
                        pred.matches(&entity_type, None, None)
                    }
                    _ => false,
                });
            }

            AdvancementTrigger::CrafterRecipeCrafted { recipe_id } => {
                self.trigger_criterion_event(
                    "minecraft:crafter_recipe_crafted",
                    |cond| match cond {
                        CriterionConditions::CrafterRecipeCrafted(r) => {
                            predicate::matches_id(r, &recipe_id)
                        }
                        _ => false,
                    },
                );
            }

            AdvancementTrigger::SpearMobs { count } => {
                self.trigger_criterion_event("minecraft:spear_mobs", |cond| match cond {
                    CriterionConditions::SpearMobs { count: req } => req.is_none_or(|r| count >= r),
                    _ => false,
                });
            }

            AdvancementTrigger::Tick => {
                self.trigger_criterion_event("minecraft:tick", |_cond| true);
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn block_contact_and_ender_eye_use_their_gameplay_context()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        Block, advancement_definition::AdvancementDefinitions, dimension::Dimension,
    };
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Contact")?;
    let id = Identifier::parse("example:contact")?;
    let definition = Arc::new(DefinitionCodecContext::new()?.decode_advancement(
        id.clone(),
        r#"{"criteria":{
            "entered":{"trigger":"enter_block","conditions":{"blocks":"repeater","state":{"powered":"true"}}},
            "eye":{"trigger":"used_ender_eye","conditions":{"distance":{"min":5,"max":5}}}
        }}"#,
    )?);
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition.clone())].into()).into(),
        ));
    };

    let position = BlockPos::new(0, 64, 0);
    player
        .get_entity()
        .pos
        .store(pumpkin_util::math::vector3::Vector3::new(0.0, 64.0, 0.0));
    let repeater = &Block::REPEATER;
    let powered = repeater
        .parse_property("powered", "true")
        .map_err(|error| format!("{error:?}"))?;
    let powered = repeater
        .with_property(repeater.default_state.id, powered)
        .ok_or("missing powered state")?;
    let collide = |state| {
        world.block_registry.on_entity_collision(
            repeater,
            &world,
            player.as_ref(),
            &position,
            state,
            &server,
        );
    };
    collide(repeater.default_state);
    player.trigger_ender_eye(BlockPos::new(3, 10, 3));
    assert!(
        !player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .contains_key(&id)
    );
    collide(pumpkin_data::BlockState::from_id(powered));
    player.trigger_ender_eye(BlockPos::new(3, 10, 4));
    assert!(player.has_advancement(definition.as_ref()));
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn busy_advancements_preserve_blowback_on_tick_or_disconnect()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::{Advancement, dimension::Dimension, entity::EntityType};
    use uuid::Uuid;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    for disconnect in [false, true] {
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "KillCredit")?;
        let blowback = Advancement::ADVENTURE_BLOWBACK;
        let origin = player.position();
        let victim =
            crate::entity::r#type::from_type(&EntityType::BREEZE, origin, &world, Uuid::new_v4());
        let direct = crate::entity::r#type::from_type(
            &EntityType::BREEZE_WIND_CHARGE,
            origin,
            &world,
            Uuid::new_v4(),
        );
        let pending_count = {
            let mut adv = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            adv.set_player(&player);
            player.trigger_advancement(AdvancementTrigger::PlayerKilledEntity {
                origin,
                entity_type_resource: "minecraft:breeze".into(),
                horizontal_distance: 3.0,
                absolute_distance: 3.0,
                damage_type: DamageType::WIND_CHARGE,
                direct_entity_type: Some("breeze_wind_charge"),
                victim: Some(victim),
                victim_snapshot: None,
                direct_entity: Some(direct),
                cause_entity: Some(
                    std::sync::Arc::clone(&player) as std::sync::Arc<dyn EntityBase>
                ),
            });
            player.retry_pending_kills();
            player.pending_kills.try_read()?.len()
        };
        assert_eq!(pending_count, 1);
        assert!(!player.has_advancement(blowback));
        if disconnect {
            // A plugin can remove the player from inside an award callback.
            let permit = player.pending_kills.try_read()?;
            tokio::time::timeout(std::time::Duration::from_secs(3), player.remove()).await?;
            drop(permit);
            player.save_on_disconnect(&server).await;
            let mut saved = server
                .advancement_manager
                .clone()
                .new_player_advancement(player.gameprofile.id);
            saved.load()?;
            assert!(saved.progress.get_mut_or_start_progress(blowback).is_done());
        } else {
            player.tick(&server);
        }
        assert!(player.pending_kills.try_read()?.is_empty());
        assert!(player.has_advancement(blowback));
        assert_eq!(
            (player.get_experience_level(), player.get_total_experience()),
            pumpkin_util::math::experience::total_to_level_and_points(blowback.reward.experience)
        );
    }
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn listener_predicates_use_the_players_bound_reload_generation()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{data::datapack::resource_snapshot::ResourceSnapshot, entity::ai::test_support};
    use pumpkin_data::{
        advancement_definition::{AdvancementDefinition, AdvancementDefinitions},
        dimension::Dimension,
    };
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) =
        test_support::java_sound_recipient(&server, &world, "PredicateGeneration")?;
    let id = Identifier::parse("test:bound_predicate")?;
    let definition = Arc::new(AdvancementDefinition::decode(
        id.clone(),
        r#"{"criteria":{"tick":{"trigger":"tick","conditions":{"player":{"type":"reference","name":"test:enabled"}}}}}"#,
    )?);
    let mut snapshot = ResourceSnapshot::from(AdvancementDefinitions::new(
        [(id.clone(), definition)].into(),
    ));
    Arc::make_mut(&mut snapshot.predicates).insert(
        "test:enabled".to_owned(),
        pumpkin_data::advancement_condition::ContextPredicate::Constant(true),
    );
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(snapshot.clone()));
    };
    Arc::make_mut(&mut snapshot.predicates).insert(
        "test:enabled".to_owned(),
        pumpkin_data::advancement_condition::ContextPredicate::Constant(false),
    );
    // Reload publishes the resource snapshot before reconciling individual players.
    server
        .advancement_manager
        .definitions
        .store(Arc::new(snapshot));
    player.trigger_advancement(AdvancementTrigger::Tick);
    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map[&id]
            .is_done()
    );
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn tick_does_not_ignore_player_conditions_across_rebinds()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::{
            definition_codec::DefinitionCodecContext, resource_snapshot::ResourceSnapshot,
        },
        entity::ai::test_support,
    };
    use pumpkin_data::{advancement_definition::AdvancementDefinitions, dimension::Dimension};
    use std::sync::Arc;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Conditions")?;
    let context = DefinitionCodecContext::new()?;
    let id = pumpkin_util::identifier::Identifier::vanilla_static("test");
    let definition = Arc::new(context.decode_advancement(id.clone(),
        r#"{"criteria":{"a":{"trigger":"tick"},"b":{"trigger":"tick","conditions":{"player":{"type":"random_chance","chance":0}}},"c":{"trigger":"tick","conditions":{"player":{"type":"random_chance","chance":1}}}}}"#)?);
    let shares_conditions = {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(ResourceSnapshot::from(
            AdvancementDefinitions::new([(id.clone(), definition.clone())].into()),
        )));
        let listener = state.active_listeners["minecraft:tick"]
            .iter()
            .find(|listener| listener.criterion.as_ref() == "b")
            .ok_or("missing listener")?;
        Arc::ptr_eq(&listener.conditions, definition.criteria["b"].conditions())
    };
    assert!(shares_conditions);
    player.trigger_advancement(AdvancementTrigger::Tick);
    let progress_preserved = {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let progress = &state.progress.map[&id];
        assert!(progress.is_criterion_done("a"));
        assert!(!progress.is_criterion_done("b"));
        assert!(progress.is_criterion_done("c"));
        let replacement = Arc::new(context.decode_advancement(
            id.clone(),
            r#"{"criteria":{"a":{"trigger":"tick"},"b":{"trigger":"tick"},"c":{"trigger":"tick"}}}"#,
        )?);
        state.rebind(Arc::new(ResourceSnapshot::from(
            AdvancementDefinitions::new([(id.clone(), replacement)].into()),
        )));
        state.progress.map[&id].is_criterion_done("a")
    };
    assert!(progress_preserved);
    player.trigger_advancement(AdvancementTrigger::Tick);
    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map[&id]
            .is_done()
    );
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn enchanted_levels_use_the_event_value_and_both_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::player::advancement::AdvancementProgress;
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{advancement_definition::AdvancementDefinitions, dimension::Dimension};
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Enchant")?;
    let context = DefinitionCodecContext::new()?;
    let id = Identifier::vanilla_static("test");
    let definition = Arc::new(context.decode_advancement(id.clone(),
        r#"{"criteria":{"a":{"trigger":"enchanted_item","conditions":{"levels":{"min":2,"max":10}}}}}"#)?);
    for level in [1, 11, 2] {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition.clone())].into()).into(),
        ));
        drop(state);
        player.trigger_advancement(AdvancementTrigger::EnchantedItem { levels: level });
        assert_eq!(
            player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .progress
                .map
                .get(&id)
                .is_some_and(AdvancementProgress::is_done),
            level == 2
        );
    }
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn enchanting_screen_reports_spent_levels_to_advancements()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, dimension::Dimension, item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::{
        enchanting::enchanting_screen_handler::EnchantingTableScreenHandler,
        inventory::{Inventory, SimpleInventory},
        screen_handler::ScreenHandler,
    };
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Table")?;
    let context = DefinitionCodecContext::new()?;
    let id = Identifier::vanilla_static("table_test");
    let definition = Arc::new(context.decode_advancement(
        id.clone(),
        r#"{"criteria":{"a":{"trigger":"enchanted_item","conditions":{"levels":3}}}}"#,
    )?);
    let id = {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition)].into()).into(),
        ));
        id
    };
    player.set_experience_level(30, false);
    let inventory: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(2));
    inventory.set_stack(0, ItemStack::new(1, &Item::DIAMOND_SWORD));
    inventory.set_stack(1, ItemStack::new(3, &Item::LAPIS_LAZULI));
    let mut handler = EnchantingTableScreenHandler::new(1, &player.inventory, &inventory, 19, 15);
    handler.update_enchantments(player.as_ref());
    assert!(handler.level_requirements[2] > 3);
    assert!(handler.on_button_click(player.as_ref(), 2));
    player.check_inventory_advancements();
    assert!(inventory.get_stack(0).has_enchantments());
    assert_eq!(inventory.get_stack(1).item_count, 0);
    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map[&id]
            .is_done()
    );
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn animal_criteria_use_child_parents_and_live_variant_components()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity,
        ai::test_support,
        passive::{cat::CatEntity, wolf::WolfEntity},
    };
    use pumpkin_data::{
        cat_variant::CatVariant, dimension::Dimension, entity::EntityType,
        wolf_variant::WolfVariant,
    };
    use pumpkin_util::{identifier::Identifier, math::vector3::Vector3};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Animals")?;
    let snapshot = server.advancement_manager.definitions.load_full();
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(snapshot);
    };
    let got = |advancement, criterion| {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&Identifier::vanilla_static(advancement))
            .is_some_and(|progress| progress.is_criterion_done(criterion))
    };

    let make = |kind| Entity::new(world.clone(), Vector3::default(), kind);
    let cow = make(&EntityType::COW);
    let frog = make(&EntityType::FROG);
    let horse = make(&EntityType::HORSE);
    let donkey = make(&EntityType::DONKEY);
    let mule = make(&EntityType::MULE);
    let bred = "husbandry/bred_all_animals";
    player.trigger_breeding(&cow, &cow, None);
    assert!(!got(bred, "minecraft:cow"));
    player.trigger_breeding(&frog, &cow, None);
    assert!(!got(bred, "minecraft:frog"));
    player.trigger_breeding(&cow, &cow, Some(&cow));
    assert!(got(bred, "minecraft:cow"));
    player.trigger_breeding(&frog, &frog, None);
    assert!(got(bred, "minecraft:frog"));
    player.trigger_breeding(&horse, &donkey, Some(&mule));
    assert!(got(bred, "minecraft:mule"));
    assert!(!got(bred, "minecraft:horse"));
    assert!(!got(bred, "minecraft:donkey"));

    let cat = CatEntity::new(make(&EntityType::CAT));
    let wolf = WolfEntity::new(make(&EntityType::WOLF));
    cat.set_variant(CatVariant::Tabby.id());
    wolf.set_variant(WolfVariant::Rusty);
    player.trigger_taming(cat.as_ref());
    player.trigger_taming(wolf.as_ref());
    assert!(got("husbandry/complete_catalogue", "minecraft:tabby"));
    assert!(!got("husbandry/complete_catalogue", "minecraft:calico"));
    assert!(got("husbandry/whole_pack", "minecraft:rusty"));
    assert!(!got("husbandry/whole_pack", "minecraft:pale"));

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn effects_changed_checks_the_active_effect_and_its_source()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, dimension::Dimension, effect::StatusEffect,
        entity::EntityType, potion::Effect,
    };
    use pumpkin_util::{identifier::Identifier, math::vector3::Vector3};
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Effects")?;
    let context = DefinitionCodecContext::new()?;
    let id = Identifier::vanilla_static("test");
    let definition = context.decode_advancement(id.clone(), r#"{
        "criteria":{"a":{"trigger":"effects_changed","conditions":{
            "effects":{"minecraft:regeneration":{"amplifier":1,"duration":{"min":30},"ambient":false,"visible":true}},
            "source":{"type":"entity_properties","entity":"this","predicate":{"entity_type":"minecraft:axolotl"}}
        }}}
    }"#)?;
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), Arc::new(definition))].into()).into(),
        ));
    };
    let got = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(|progress| progress.is_criterion_done("a"))
    };
    let axolotl = crate::entity::Entity::new(world, Vector3::default(), &EntityType::AXOLOTL);
    assert!(
        player
            .living_entity
            .add_effect(Effect::new(&StatusEffect::REGENERATION, 30, 1))
    );
    assert!(!got());
    player
        .living_entity
        .remove_effect(&StatusEffect::REGENERATION);
    assert!(player.living_entity.add_effect_with_source(
        Effect::new(&StatusEffect::REGENERATION, 29, 1),
        Some(&axolotl),
    ));
    assert!(!got());
    assert!(player.living_entity.add_effect_with_source(
        Effect::new(&StatusEffect::REGENERATION, 30, 1),
        Some(&axolotl),
    ));
    assert!(got());

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn player_pickup_reports_both_roles_and_the_fully_collected_stack()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::resource_snapshot::ResourceSnapshot,
        entity::{Entity, ai::test_support, item::ItemEntity},
    };
    use pumpkin_data::{
        advancement_definition::{AdvancementDefinition, AdvancementDefinitions},
        dimension::Dimension,
        entity::EntityType,
        item::Item,
    };
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (thrower, _thrower_peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    let (picker, _picker_peer) = test_support::java_sound_recipient(&server, &world, "Picker")?;
    let id = Identifier::vanilla_static("pickup");
    let definition = Arc::new(AdvancementDefinition::decode(
        id.clone(),
        r#"{"criteria":{
            "thrower":{"trigger":"minecraft:thrown_item_picked_up_by_entity",
                "conditions":{"item":{"items":"minecraft:apple","count":2}}},
            "picker":{"trigger":"minecraft:thrown_item_picked_up_by_player",
                "conditions":{"item":{"items":"minecraft:apple","count":2}}}
        }}"#,
    )?);
    let definitions = Arc::new(ResourceSnapshot::from(AdvancementDefinitions::new(
        [(id.clone(), definition.clone())].into(),
    )));
    for player in [&thrower, &picker] {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(player);
        state.rebind(definitions.clone());
    }

    let item = ItemEntity::new(
        Entity::new(world, picker.position(), &EntityType::ITEM),
        ItemStack::new(2, &Item::APPLE),
    );
    item.set_thrower(thrower.get_entity().entity_uuid);
    item.set_pickup_delay(0);
    item.on_player_collision(&picker);
    for (player, expected, other) in [
        (&thrower, "thrower", "picker"),
        (&picker, "picker", "thrower"),
    ] {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(state.revoke_definition(&definition, expected));
        assert!(!state.revoke_definition(&definition, other));
    }

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn boarding_with_a_goat_uses_the_committed_passenger_list()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::{identifier::Identifier, math::vector3::Vector3};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
    let definitions = server.advancement_manager.definitions.load_full();
    let criterion = "ride_a_boat_with_a_goat";
    let id = Identifier::vanilla_static("husbandry/ride_a_boat_with_a_goat");
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(definitions.clone());
    };

    for player_boards_first in [false, true] {
        let position = Vector3::new(0.5, 65.0, 0.5);
        let boat = from_type(
            &EntityType::OAK_BOAT,
            position,
            &world,
            uuid::Uuid::new_v4(),
        );
        let goat = from_type(&EntityType::GOAT, position, &world, uuid::Uuid::new_v4());
        let rider: std::sync::Arc<dyn EntityBase> = player.clone();
        let (first, second) = if player_boards_first {
            (rider, goat)
        } else {
            (goat, rider)
        };
        assert!(boat.get_entity().add_passenger_forced(boat.clone(), first));
        assert!(boat.get_entity().add_passenger_forced(boat.clone(), second));
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(state.revoke_definition(&definitions.definitions[&id], criterion));
    }

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn fishing_and_target_criteria_use_event_context() -> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, ai::test_support, item::ItemEntity};
    use pumpkin_data::{
        dimension::Dimension, entity::EntityType, item::Item, item_stack::ItemStack,
    };
    use pumpkin_util::{identifier::Identifier, math::vector3::Vector3};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Events")?;
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(server.advancement_manager.definitions.load_full());
    };
    let got = |advancement, criterion| {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&Identifier::vanilla_static(advancement))
            .is_some_and(|progress| progress.is_criterion_done(criterion))
    };

    let rod = ItemStack::new(1, &Item::FISHING_ROD);
    let bobber = Entity::new(
        world.clone(),
        Vector3::default(),
        &EntityType::FISHING_BOBBER,
    );
    player.trigger_fishing_catch(&rod, &bobber, &[]);
    assert!(!got("husbandry/fishy_business", "cod"));
    player.trigger_fishing_catch(&rod, &bobber, &[ItemStack::new(1, &Item::COD)]);
    assert!(got("husbandry/fishy_business", "cod"));
    let fishy_business = server.advancement_manager.definitions.load_full();
    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .revoke_definition(
                &fishy_business.definitions
                    [&Identifier::vanilla_static("husbandry/fishy_business")],
                "cod",
            )
    );
    let item = ItemEntity::new(
        Entity::new(world.clone(), Vector3::default(), &EntityType::ITEM),
        ItemStack::new(1, &Item::SALMON),
    );
    player.trigger_fishing_catch(&rod, &item, &[]);
    assert!(got("husbandry/fishy_business", "salmon"));

    let origin = player.position();
    let arrow = Entity::new(
        world,
        origin + Vector3::new(29.0, 0.0, 0.0),
        &EntityType::ARROW,
    );
    player.trigger_target_hit(&arrow, 15);
    assert!(!got("adventure/bullseye", "bullseye"));
    arrow.set_pos(origin + Vector3::new(30.0, 0.0, 0.0));
    player.trigger_target_hit(&arrow, 14);
    assert!(!got("adventure/bullseye", "bullseye"));
    player.trigger_target_hit(&arrow, 15);
    assert!(got("adventure/bullseye", "bullseye"));

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn bee_nest_matches_exact_occupant_count_and_enchanted_tool()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::{
        Block, data_component_impl::EnchantmentsImpl, dimension::Dimension,
        enchantment::Enchantment, item::Item, item_stack::ItemStack,
    };
    use pumpkin_util::identifier::Identifier;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Bees")?;
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(server.advancement_manager.definitions.load_full());
    };
    let id = Identifier::vanilla_static("husbandry/silk_touch_nest");
    let done = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(super::AdvancementProgress::is_done)
    };

    let mut tool = ItemStack::new(1, &Item::DIAMOND_AXE);
    player.trigger_destroyed_bee_nest(Block::BEE_NEST.default_state.id, &tool, 3);
    assert!(!done());
    tool.set_data_component(EnchantmentsImpl {
        enchantment: vec![(&Enchantment::SILK_TOUCH, 1)].into(),
    });
    player.trigger_destroyed_bee_nest(Block::BEEHIVE.default_state.id, &tool, 3);
    player.trigger_destroyed_bee_nest(Block::BEE_NEST.default_state.id, &tool, 2);
    player.trigger_destroyed_bee_nest(Block::BEE_NEST.default_state.id, &tool, 4);
    assert!(!done());
    player.trigger_destroyed_bee_nest(Block::BEE_NEST.default_state.id, &tool, 3);
    assert!(done());

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn recipe_criteria_require_the_selected_recipe_and_distinct_input_slots()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
    use pumpkin_util::identifier::Identifier;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Crafter")?;
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(server.advancement_manager.definitions.load_full());
    };
    let id = Identifier::vanilla_static("adventure/craft_decorated_pot_using_only_sherds");
    let done = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(super::AdvancementProgress::is_done)
    };

    let sherd = ItemStack::new(4, &Item::ANGLER_POTTERY_SHERD);
    let ingredients = [sherd.clone(), sherd.clone(), sherd.clone(), sherd];
    player.trigger_recipe_craft(
        "minecraft:recipe_crafted",
        "minecraft:decorated_pot",
        &ingredients[..3],
    );
    player.trigger_recipe_craft(
        "minecraft:recipe_crafted",
        "minecraft:crafter",
        &ingredients,
    );
    assert!(!done());
    player.trigger_recipe_craft(
        "minecraft:recipe_crafted",
        "minecraft:decorated_pot",
        &ingredients,
    );
    assert!(done());

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn bee_nest_destroyed_state_matches_the_destroyed_block_state()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        Block, advancement_definition::AdvancementDefinitions, dimension::Dimension, item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "BeeState")?;
    let id = Identifier::parse("example:bee_state")?;
    let definition = Arc::new(DefinitionCodecContext::new()?.decode_advancement(
        id.clone(),
        r#"{"criteria":{"a":{"trigger":"bee_nest_destroyed","conditions":{"blocks":"minecraft:bee_nest","state":{"honey_level":"3"}}}}}"#,
    )?);
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition)].into()).into(),
        ));
    };
    let done = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(super::AdvancementProgress::is_done)
    };
    let tool = ItemStack::new(1, &Item::DIAMOND_AXE);
    player.trigger_destroyed_bee_nest(Block::BEE_NEST.default_state.id, &tool, 3);
    assert!(!done());
    let honey_level = Block::BEE_NEST
        .parse_property("honey_level", "3")
        .map_err(|error| format!("{error:?}"))?;
    let matching_state = Block::BEE_NEST
        .with_property(Block::BEE_NEST.default_state.id, honey_level)
        .ok_or("missing honey level state")?;
    let wrong_level = Block::BEE_NEST
        .parse_property("honey_level", "2")
        .map_err(|error| format!("{error:?}"))?;
    let wrong_state = Block::BEE_NEST
        .with_property(Block::BEE_NEST.default_state.id, wrong_level)
        .ok_or("missing honey level state")?;
    player.trigger_destroyed_bee_nest(wrong_state, &tool, 3);
    assert!(!done());
    player.trigger_destroyed_bee_nest(matching_state, &tool, 3);
    assert!(done());

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn multiple_inventory_item_predicates_can_match_one_stack()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, dimension::Dimension, item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_util::{Hand, identifier::Identifier};
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Inventory")?;
    let id = Identifier::parse("example:distinct_inventory")?;
    let definition = Arc::new(DefinitionCodecContext::new()?.decode_advancement(
        id.clone(),
        r#"{"criteria":{"a":{"trigger":"inventory_changed","conditions":{"items":[{"items":"minecraft:apple"},{"items":"minecraft:apple"}]}}}}"#,
    )?);
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition)].into()).into(),
        ));
    };
    let done = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(super::AdvancementProgress::is_done)
    };

    let apple = ItemStack::new(1, &Item::APPLE);
    player
        .inventory
        .set_stack_in_hand(Hand::Right, apple.clone());
    player.trigger_inventory_changed(
        std::slice::from_ref(&apple),
        &Player::inventory_advancement_snapshot(&player.inventory),
    );
    assert!(done());

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn inventory_slot_counts_cover_the_vanilla_player_container()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, dimension::Dimension, item_stack::ItemStack,
    };
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Slots")?;
    let id = Identifier::parse("example:inventory_slots")?;
    let definition = Arc::new(DefinitionCodecContext::new()?.decode_advancement(
        id.clone(),
        r#"{"criteria":{"a":{"trigger":"inventory_changed","conditions":{"slots":{"empty":{"min":41,"max":41}}}}}}"#,
    )?);
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition)].into()).into(),
        ));
    };

    player.trigger_inventory_changed(
        std::slice::from_ref(ItemStack::EMPTY),
        &Player::inventory_advancement_snapshot(&player.inventory),
    );
    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(super::AdvancementProgress::is_done)
    );

    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn queued_inventory_event_keeps_its_original_slot_counts()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        data::datapack::definition_codec::DefinitionCodecContext, entity::ai::test_support,
    };
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, dimension::Dimension, item::Item,
    };
    use pumpkin_util::identifier::Identifier;
    use std::sync::Arc;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Snapshot")?;
    let id = Identifier::parse("example:impossible_inventory")?;
    let definition = Arc::new(DefinitionCodecContext::new()?.decode_advancement(id.clone(),
        r#"{"criteria":{"a":{"trigger":"inventory_changed","conditions":{"items":[{"items":"minecraft:apple"}],"slots":{"occupied":0}}}}}"#)?);
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition)].into()).into(),
        ));
    };
    let apple = ItemStack::new(1, &Item::APPLE);
    player.inventory.set_slot(0, apple.clone());
    let snapshot = Player::inventory_advancement_snapshot(&player.inventory);
    player.queue_inventory_advancement(InventoryAdvancementEvent::SlotChanged(apple, snapshot));
    player.inventory.set_slot(0, ItemStack::EMPTY.clone());
    player.check_inventory_advancements();
    assert!(
        !player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(super::AdvancementProgress::is_done)
    );
    server.stop();
    server.shutdown().await;
    Ok(())
}
