use crate::entity::Entity;
use crate::entity::mob::piglin_ai::PiglinAi;
use crate::entity::player::Player;
use crate::entity::player::advancement::PlayerAdvancement;
use crate::entity::player::advancement::predicate::{self, CriterionConditions, KilledArrowVictim};
use pumpkin_data::damage::DamageType;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::math::position::BlockPos;
use std::sync::atomic::Ordering;

#[derive(Clone)]
pub enum AdvancementTrigger {
    InventoryChanged,
    PlayerKilledEntity {
        entity_type_resource: String,
        horizontal_distance: f64,
        absolute_distance: f64,
        damage_type: DamageType,
        direct_entity_type: Option<&'static str>,
    },
    KilledByArrow {
        origin: pumpkin_util::math::vector3::Vector3<f64>,
        victims: Vec<KilledArrowVictim>,
        fired_from_weapon: Option<ItemStack>,
    },
    EnterDimension {
        dimension: String,
    },
    SleptInBed,
    ConsumeItem {
        item_id: String,
    },
    PlacedBlock {
        block_id: String,
    },
    EnterBlock {
        block_id: String,
    },
    FishedItem {
        item_id: String,
    },
    DeflectedDamage,
    PlayerKilled,
    BredAnimal {
        parent_type: String,
    },
    LaunchedEyeOfEnder,
    GlowedSign,
    DealtOverkillDamage,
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
    FilledBucket {
        item_id: String,
    },
    UsingItem {
        item_id: String,
        looking_at: Option<String>,
    },
    ConstructBeacon {
        level: i32,
    },
    SlideDownBlock {
        block_id: String,
    },
    RecipeCrafted {
        recipe_id: String,
    },
    RecipeUnlocked {
        recipe_id: String,
    },
    PlayerGeneratesContainerLoot {
        loot_table_id: String,
    },
    EnchantedItem {
        levels: i32,
    },
    BrewedPotion,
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
    ShotCrossbow {
        item_id: String,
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
    KillMobNearSculkCatalyst,
    HeroOfTheVillage,
    PlayerInteractedWithEntity {
        entity_type: String,
        item_id: String,
        is_baby: bool,
        player_wearing_safe_armor: bool,
    },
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
    UsedTotem {
        item_id: String,
    },
    Tick,
}

impl Player {
    /// Evaluates any active criteria listeners for the given trigger type against the provided predicate.
    pub fn trigger_criterion_event(
        &self,
        trigger_type: &str,
        predicate_matcher: impl Fn(&CriterionConditions) -> bool,
    ) {
        if let Ok(adv) = self.advancements.try_lock() {
            Self::evaluate_criteria(adv, trigger_type, predicate_matcher);
        }
    }

    fn award_matched(
        mut adv: std::sync::MutexGuard<'_, PlayerAdvancement>,
        matched: Vec<(&'static pumpkin_data::Advancement, &'static str)>,
    ) {
        if matched.is_empty() {
            return;
        }
        let to_finish = {
            let Some(player) = adv.player.upgrade() else {
                return;
            };

            let mut awards = Vec::with_capacity(matched.len());
            for (advancement, criterion) in matched {
                let award = adv.award(advancement, criterion);
                if award.completed {
                    awards.push((player.clone(), advancement, award));
                }
            }
            awards
        };

        drop(adv);
        for (player, advancement, award) in to_finish {
            PlayerAdvancement::finish_award(&player, advancement, award);
        }
    }

    fn evaluate_criteria(
        adv: std::sync::MutexGuard<'_, PlayerAdvancement>,
        trigger_type: &str,
        predicate_matcher: impl Fn(&CriterionConditions) -> bool,
    ) {
        let matched = {
            let Some(listeners) = adv.active_listeners.get(trigger_type) else {
                return;
            };

            if listeners.is_empty() {
                return;
            }

            let mut matched = Vec::new();
            for listener in listeners {
                if predicate_matcher(&listener.conditions) {
                    matched.push((listener.advancement, listener.criterion));
                }
            }
            matched
        };

        Self::award_matched(adv, matched);
    }

    /// Evaluates `minecraft:effects_changed` against the player's current effects and source.
    pub fn trigger_effects_changed(&self, source: Option<&dyn crate::entity::EntityBase>) {
        let effects = self.get_active_effects();
        let origin = self.position();

        self.trigger_criterion_event("minecraft:effects_changed", |cond| match cond {
            CriterionConditions::EffectsChanged {
                effects: expected,
                source: expected_source,
            } => {
                expected.matches(&effects)
                    && expected_source.as_ref().is_none_or(|expected_source| {
                        source.is_some_and(|source| expected_source.matches_entity(source, origin))
                    })
            }
            CriterionConditions::Custom { .. } => true,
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
        trigger: AdvancementTrigger,
    ) {
        if let Some(adv) = self.try_kill_advancements() {
            self.award_kill(adv, trigger);
        } else {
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
            AdvancementTrigger::KilledByArrow {
                origin,
                victims,
                fired_from_weapon,
            } => {
                Self::evaluate_criteria(adv, "minecraft:killed_by_arrow", |cond| match cond {
                    CriterionConditions::KilledByArrow(pred) => {
                        pred.matches(origin, &victims, fired_from_weapon.as_ref())
                    }
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::KillMobNearSculkCatalyst => {
                Self::evaluate_criteria(adv, "minecraft:kill_mob_near_sculk_catalyst", |_cond| {
                    let pos = self.position().to_block_pos();
                    let world = self.world();
                    for dx in -8..=8 {
                        for dy in -8..=8 {
                            for dz in -8..=8 {
                                let check = BlockPos::new(pos.0.x + dx, pos.0.y + dy, pos.0.z + dz);
                                if world.get_block(&check) == &pumpkin_data::Block::SCULK_CATALYST {
                                    return true;
                                }
                            }
                        }
                    }
                    false
                });
            }

            AdvancementTrigger::PlayerKilledEntity {
                entity_type_resource,
                horizontal_distance,
                absolute_distance,
                damage_type,
                direct_entity_type,
            } => {
                Self::evaluate_criteria(adv, "minecraft:player_killed_entity", |cond| match cond {
                    CriterionConditions::PlayerKilledEntity(pred) => pred.matches(
                        &entity_type_resource,
                        horizontal_distance,
                        absolute_distance,
                        damage_type,
                        direct_entity_type,
                    ),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }
            _ => (),
        }
    }

    pub(crate) fn trigger_interacted_with_entity(&self, entity: &Entity, stack: &ItemStack) {
        self.trigger_advancement(AdvancementTrigger::PlayerInteractedWithEntity {
            entity_type: format!("minecraft:{}", entity.entity_type.resource_name),
            item_id: stack.item.registry_key.to_string(),
            is_baby: entity.age.load(Ordering::Relaxed) < 0,
            player_wearing_safe_armor: PiglinAi::is_wearing_safe_armor(&self.living_entity),
        });
    }

    /// Evaluates data-driven advancement triggers for the player.
    #[expect(
        clippy::too_many_lines,
        reason = "dispatching all advancement triggers"
    )]
    pub fn trigger_advancement(&self, trigger: AdvancementTrigger) {
        match trigger {
            AdvancementTrigger::InventoryChanged => {
                let mut inventory_items: Vec<predicate::IndexedInventoryItem<'_>> = Vec::new();
                let mut held_inline = [0u16; 48];
                let mut held_inline_len = 0usize;
                let mut held_overflow: Option<Vec<u16>> = None;
                let mut slots_full = 0;
                let mut slots_empty = 0;
                let mut slots_occupied = 0;

                let mut push_held_id = |id: u16| {
                    if let Some(vec) = &mut held_overflow {
                        if !vec.contains(&id) {
                            vec.push(id);
                        }
                    } else if !held_inline[..held_inline_len].contains(&id) {
                        if held_inline_len < held_inline.len() {
                            held_inline[held_inline_len] = id;
                            held_inline_len += 1;
                        } else {
                            let mut vec = Vec::with_capacity(held_inline.len() + 16);
                            vec.extend_from_slice(&held_inline);
                            vec.push(id);
                            held_overflow = Some(vec);
                        }
                    }
                };

                if let Ok(main_inv) = self.inventory.main_inventory.try_read() {
                    inventory_items.reserve(main_inv.len());
                    for stack in main_inv.iter() {
                        if stack.is_empty() {
                            slots_empty += 1;
                        } else {
                            slots_occupied += 1;
                            if stack.item_count >= 64 {
                                slots_full += 1;
                            }
                            let id = stack.item.id;
                            push_held_id(id);
                            inventory_items.push(predicate::IndexedInventoryItem {
                                item_id: id,
                                key: stack.item.registry_key,
                                count: u32::from(stack.item_count),
                                enchantments: &[],
                            });
                        }
                    }
                }
                if let Ok(equipment) = self.inventory.entity_equipment.try_lock() {
                    for stack in equipment.equipment.values() {
                        if !stack.is_empty() {
                            let id = stack.item.id;
                            push_held_id(id);
                            inventory_items.push(predicate::IndexedInventoryItem {
                                item_id: id,
                                key: stack.item.registry_key,
                                count: u32::from(stack.item_count),
                                enchantments: &[],
                            });
                        }
                    }
                }

                let held_ids: &[u16] = held_overflow
                    .as_deref()
                    .unwrap_or(&held_inline[..held_inline_len]);
                if let Ok(mut adv) = self.advancements.try_lock() {
                    let matched = adv.match_inventory_changed(
                        held_ids,
                        &inventory_items,
                        slots_full,
                        slots_empty,
                        slots_occupied,
                    );
                    Self::award_matched(adv, matched);
                }
            }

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
                    CriterionConditions::Location(pred) => pred.matches(
                        (pos.x, pos.y, pos.z),
                        Some(biome),
                        Some(dimension),
                        step_block,
                        None,
                        None,
                        stepping_block,
                        feet_item.as_deref(),
                    ),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::PlayerKilledEntity { .. }
            | AdvancementTrigger::KilledByArrow { .. }
            | AdvancementTrigger::KillMobNearSculkCatalyst => {
                if let Some(pending) = self.begin_kill_credit() {
                    self.credit_kill(&pending, trigger);
                }
            }

            AdvancementTrigger::EnterDimension { dimension } => {
                self.trigger_criterion_event("minecraft:changed_dimension", |cond| match cond {
                    CriterionConditions::ChangedDimension(pred) => pred.matches(None, &dimension),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::SleptInBed => {
                self.trigger_criterion_event("minecraft:slept_in_bed", |_cond| true);
            }

            AdvancementTrigger::ConsumeItem { item_id } => {
                self.trigger_criterion_event("minecraft:consume_item", |cond| match cond {
                    CriterionConditions::ConsumeItem(pred) => pred.matches(&item_id, 1, &[]),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::PlacedBlock { block_id } => {
                self.trigger_criterion_event("minecraft:placed_block", |cond| match cond {
                    CriterionConditions::PlacedBlock(pred) => pred.matches(&block_id, None),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::EnterBlock { block_id } => {
                self.trigger_criterion_event("minecraft:enter_block", |cond| match cond {
                    CriterionConditions::EnterBlock(pred) => {
                        pred.matches(pumpkin_data::tag::RegistryKey::Block, &block_id)
                    }
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::FishedItem { item_id } => {
                self.trigger_criterion_event("minecraft:fishing_rod_hooked", |cond| match cond {
                    CriterionConditions::FishingRodHooked(pred) => pred.matches(&item_id, 1, &[]),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::DeflectedDamage => {
                self.trigger_criterion_event("minecraft:entity_hurt_player", |cond| match cond {
                    CriterionConditions::EntityHurtPlayer(pred) => pred.matches(true, true, None),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::PlayerKilled => {
                self.trigger_criterion_event("minecraft:entity_killed_player", |_cond| true);
            }

            AdvancementTrigger::BredAnimal { parent_type } => {
                self.trigger_criterion_event("minecraft:bred_animals", |cond| match cond {
                    CriterionConditions::BredAnimals(pred) => pred.matches(&parent_type),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::LaunchedEyeOfEnder => {
                self.trigger_criterion_event("minecraft:used_ender_eye", |_cond| true);
            }

            AdvancementTrigger::GlowedSign => {
                self.trigger_criterion_event("minecraft:item_used_on_block", |_cond| true);
            }

            AdvancementTrigger::DealtOverkillDamage => {
                self.trigger_criterion_event("minecraft:player_hurt_entity", |cond| match cond {
                    CriterionConditions::PlayerHurtEntity(pred) => pred.matches_with_context(
                        false,
                        false,
                        true,
                        Some(100.0),
                        Some("minecraft:player"),
                    ),
                    CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::Bullseye => {
                self.trigger_criterion_event("minecraft:target_hit", |cond| match cond {
                    CriterionConditions::TargetHit(pred) => pred.matches(15, Some(30.0)),
                    CriterionConditions::Custom { .. } => true,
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
                        CriterionConditions::Custom { .. } => true,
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
                        CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::TameAnimal { entity_type } => {
                self.trigger_criterion_event("minecraft:tame_animal", |cond| match cond {
                    CriterionConditions::TameAnimal(pred) => pred.matches(&entity_type, None, None),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::FilledBucket { item_id } => {
                self.trigger_criterion_event("minecraft:filled_bucket", |cond| match cond {
                    CriterionConditions::FilledBucket(pred) => pred.matches(&item_id, 1, &[]),
                    CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::ConstructBeacon { level } => {
                self.trigger_criterion_event("minecraft:construct_beacon", |cond| match cond {
                    CriterionConditions::ConstructBeacon(pred) => pred.matches(level),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::SlideDownBlock { block_id } => {
                self.trigger_criterion_event("minecraft:slide_down_block", |cond| match cond {
                    CriterionConditions::SlideDownBlock(pred) => {
                        pred.matches(pumpkin_data::tag::RegistryKey::Block, &block_id)
                    }
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::RecipeCrafted { recipe_id } => {
                self.trigger_criterion_event("minecraft:recipe_crafted", |cond| match cond {
                    CriterionConditions::RecipeCrafted(pred) => pred.matches(&recipe_id),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::RecipeUnlocked { recipe_id } => {
                if let Ok(adv) = self.advancements.try_lock() {
                    let matched = adv.match_recipe_unlocked(&recipe_id);
                    Self::award_matched(adv, matched);
                }
            }

            AdvancementTrigger::PlayerGeneratesContainerLoot { loot_table_id } => {
                self.trigger_criterion_event("minecraft:player_generates_container_loot", |cond| {
                    match cond {
                        CriterionConditions::PlayerGeneratesContainerLoot(lt) => {
                            predicate::matches_id(lt, &loot_table_id)
                        }
                        CriterionConditions::Custom { .. } => true,
                        _ => false,
                    }
                });
            }

            AdvancementTrigger::EnchantedItem { .. } => {
                self.trigger_criterion_event("minecraft:enchanted_item", |_cond| true);
            }

            AdvancementTrigger::BrewedPotion => {
                self.trigger_criterion_event("minecraft:brewed_potion", |_cond| true);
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
                        CriterionConditions::Custom { .. } => true,
                        _ => false,
                    },
                );
            }

            AdvancementTrigger::Levitation { distance_y } => {
                self.trigger_criterion_event("minecraft:levitation", |cond| match cond {
                    CriterionConditions::Levitation {
                        distance_y: Some(bounds),
                    } => bounds.matches(distance_y),
                    CriterionConditions::Levitation { distance_y: None }
                    | CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::FallFromHeight {
                distance_y,
                from_y,
                to_y,
            } => {
                self.trigger_criterion_event("minecraft:fall_from_height", |cond| match cond {
                    CriterionConditions::FallFromHeight {
                        distance_y: Some(bounds),
                    } => bounds.matches(distance_y) && from_y >= 319.0 && to_y <= -59.0,
                    CriterionConditions::FallFromHeight { distance_y: None } => {
                        from_y >= 319.0 && to_y <= -59.0
                    }
                    CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::Custom { .. } => true,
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
                    }
                    | CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::ShotCrossbow { item_id } => {
                self.trigger_criterion_event("minecraft:shot_crossbow", |cond| match cond {
                    CriterionConditions::ShotCrossbow(pred) => pred.matches(&item_id, 1, &[]),
                    CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::ChanneledLightning { victim_type } => {
                self.trigger_criterion_event("minecraft:channeled_lightning", |cond| match cond {
                    CriterionConditions::ChanneledLightning { victim_type: req } => req
                        .as_ref()
                        .is_none_or(|r| predicate::matches_id(r, &victim_type)),
                    CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::HeroOfTheVillage => {
                self.trigger_criterion_event("minecraft:hero_of_the_village", |_cond| true);
            }

            AdvancementTrigger::PlayerInteractedWithEntity {
                entity_type,
                item_id,
                is_baby,
                player_wearing_safe_armor,
            } => {
                self.trigger_criterion_event("minecraft:player_interacted_with_entity", |cond| {
                    match cond {
                        CriterionConditions::PlayerInteractedWithEntity {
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
                        CriterionConditions::Custom { .. } => true,
                        _ => false,
                    }
                });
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
                        CriterionConditions::Custom { .. } => true,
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
                        CriterionConditions::Custom { .. } => true,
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
                    CriterionConditions::StartedRiding(None)
                    | CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::SummonedEntity { entity_type } => {
                self.trigger_criterion_event("minecraft:summoned_entity", |cond| match cond {
                    CriterionConditions::SummonedEntity(pred) => {
                        pred.matches(&entity_type, None, None)
                    }
                    CriterionConditions::Custom { .. } => true,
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
                        CriterionConditions::Custom { .. } => true,
                        _ => false,
                    },
                );
            }

            AdvancementTrigger::SpearMobs { count } => {
                self.trigger_criterion_event("minecraft:spear_mobs", |cond| match cond {
                    CriterionConditions::SpearMobs { count: req } => req.is_none_or(|r| count >= r),
                    CriterionConditions::Custom { .. } => true,
                    _ => false,
                });
            }

            AdvancementTrigger::UsedTotem { item_id } => {
                self.trigger_criterion_event("minecraft:used_totem", |cond| match cond {
                    CriterionConditions::UsedTotem(pred) => pred.matches(&item_id, 1, &[]),
                    CriterionConditions::Custom { .. } => true,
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
async fn busy_advancements_preserve_blowback_on_tick_or_disconnect()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::{Advancement, dimension::Dimension};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    for disconnect in [false, true] {
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "KillCredit")?;
        let blowback = Advancement::ADVENTURE_BLOWBACK;
        let pending_count = {
            let mut adv = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            adv.set_player(&player);
            player.trigger_advancement(AdvancementTrigger::PlayerKilledEntity {
                entity_type_resource: "minecraft:breeze".into(),
                horizontal_distance: 3.0,
                absolute_distance: 3.0,
                damage_type: DamageType::WIND_CHARGE,
                direct_entity_type: Some("breeze_wind_charge"),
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
