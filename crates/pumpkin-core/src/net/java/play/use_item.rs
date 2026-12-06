#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_util::{math::wrap_degrees, version::JavaMinecraftVersion};

impl JavaClient {
    pub fn handle_use_item(&self, player: &Arc<Player>, use_item: &SUseItem, server: &Arc<Server>) {
        if !player.has_client_loaded() {
            return;
        }
        player.update_last_action_time();

        let inventory = player.inventory();
        let Ok(hand) = Hand::from_packet_id(use_item.hand.0) else {
            self.try_kick(&TextComponent::text("InvalidHand"));
            return;
        };
        if self.version.load() >= JavaMinecraftVersion::V_1_21
            && (!use_item.yaw.is_finite() || !use_item.pitch.is_finite())
        {
            self.try_kick(&TextComponent::text("Invalid item use rotation"));
            return;
        }
        self.update_sequence(use_item.sequence.0);

        let mut item_in_hand = inventory.get_stack_in_hand(hand);
        let boat = server.item_registry.boat_item(item_in_hand.item.id);
        let boat_source = boat.and_then(|boat| {
            let slot_type = crate::entity::hand_equipment_slot(hand);
            let slot = inventory.equipment_slot_index(&slot_type)?;
            Some((boat, player.world(), slot))
        });

        let mut consume_event =
            crate::plugin::api::events::player::player_item_consume::PlayerItemConsumeEvent::new(
                player.clone(),
                item_in_hand.item.registry_key.to_string(),
            );
        consume_event = server.plugin_manager.fire_blocking(server, consume_event);
        if consume_event.cancelled {
            return;
        }

        if let Some((boat, world, slot)) = boat_source {
            self.use_boat_from_hand(
                server,
                player,
                use_item,
                hand,
                boat,
                &world,
                slot,
                &item_in_hand,
            );
            return;
        }

        let (item_id, _item) = (item_in_hand.item.id, item_in_hand.item);
        player.increment_stat(StatisticCategory::Used, item_id as i32, 1);

        let hit = player.world().clip(&pumpkin_world::clip::ClipContext::new(
            player.eye_position(),
            player.eye_position().add(
                &(Vector3::rotation_vector(f64::from(use_item.pitch), f64::from(use_item.yaw))
                    * 4.5),
            ),
            pumpkin_world::clip::ClipBlock::Outline,
            pumpkin_world::clip::ClipFluid::None,
        ));

        let event = if hit.is_miss {
            PlayerInteractEvent::new(player, InteractAction::RightClickAir, &Block::AIR, None)
        } else {
            let hit_pos = hit.block_pos;
            PlayerInteractEvent::new(
                player,
                InteractAction::RightClickBlock,
                player.world().get_block(&hit_pos),
                Some(hit_pos),
            )
        };
        let (item_for_use, stack_for_use) = (item_in_hand.item, item_in_hand.clone());
        let (use_yaw, use_pitch) = if self.version.load() >= JavaMinecraftVersion::V_1_21 {
            (use_item.yaw, use_item.pitch)
        } else {
            player.rotation()
        };
        Self::prepare_hand_item_for_use(player, hand, &mut item_in_hand);

        if !Self::should_continue_use_after_fish_event(server, player, hand, item_for_use) {
            return;
        }

        send_cancellable_blocking! {{
            server;
            event;
            'after: {
                server
                    .item_registry
                    .on_use_with_rotation(&stack_for_use, player, use_yaw, use_pitch, hand);
            }
        }}
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The packet and its original placement source are both required."
    )]
    fn use_boat_from_hand(
        &self,
        server: &Arc<Server>,
        player: &Arc<Player>,
        packet: &SUseItem,
        hand: Hand,
        boat: &crate::item::items::boat::BoatItem,
        world: &Arc<World>,
        slot: usize,
        expected: &ItemStack,
    ) {
        let source_is_current = || {
            let inventory = player.inventory();
            let held = inventory.get_slot(slot);
            Arc::ptr_eq(world, &player.world())
                && player.gamemode.load() != GameMode::Spectator
                && inventory.equipment_slot_index(&crate::entity::hand_equipment_slot(hand))
                    == Some(slot)
                && held.uid == expected.uid
                && held.are_equal(expected)
        };
        if !source_is_current() {
            return;
        }

        let version = self.version.load();
        let (yaw, pitch) = if version >= JavaMinecraftVersion::V_1_21 {
            let yaw = wrap_degrees(packet.yaw);
            let pitch = wrap_degrees(packet.pitch).clamp(-90.0, 90.0);
            player.get_entity().set_rotation(yaw, pitch);
            (yaw, pitch)
        } else {
            player.rotation()
        };
        let eye = player.eye_position();
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            eye,
            eye + Vector3::rotation_vector(f64::from(pitch), f64::from(yaw)) * 4.5,
            pumpkin_world::clip::ClipBlock::Outline,
            pumpkin_world::clip::ClipFluid::None,
        ));
        let event = if hit.is_miss {
            PlayerInteractEvent::new(player, InteractAction::RightClickAir, &Block::AIR, None)
        } else {
            PlayerInteractEvent::new(
                player,
                InteractAction::RightClickBlock,
                world.get_block(&hit.block_pos),
                Some(hit.block_pos),
            )
        };
        let event = server.plugin_manager.fire_blocking(server, event);
        if !event.cancelled
            && source_is_current()
            && boat.place_from_hand_in_world(expected, player, yaw, pitch, hand, world)
            && version >= JavaMinecraftVersion::V_26_3
        {
            player.swing_after_vehicle_interaction(hand, expected, false, world);
        }
    }

    fn prepare_hand_item_for_use(player: &Arc<Player>, hand: Hand, held: &mut ItemStack) {
        let inventory = player.inventory();

        let group = held
            .get_use_cooldown()
            .and_then(|c| c.cooldown_group.clone())
            .unwrap_or_else(|| held.item.registry_key.to_string());
        if player.is_on_cooldown(&group) {
            return;
        }

        if held.get_data_component::<ConsumableImpl>().is_some()
            || held.get_data_component::<BlocksAttacksImpl>().is_some()
            || held
                .get_data_component::<pumpkin_data::data_component_impl::KineticWeaponImpl>()
                .is_some()
        {
            // If its food we want to make sure we can actually consume it
            if let Some(food) = held.get_data_component::<FoodImpl>() {
                if player.can_eat(food.can_always_eat) {
                    player.living_entity.set_active_hand(
                        hand,
                        held.clone(),
                        held.get_max_use_time(),
                    );
                }
            } else {
                player
                    .living_entity
                    .set_active_hand(hand, held.clone(), held.get_max_use_time());
            }
        }
        let equipment_slot = held
            .get_data_component::<EquippableImpl>()
            .filter(|equippable| {
                equippable.swappable
                    && (equippable.slot.slot_type()
                        == pumpkin_data::data_component_impl::EquipmentType::HumanoidArmor
                        || matches!(equippable.slot, EquipmentSlot::OffHand(_)))
                    && equippable.allowed_entities.as_ref().is_none_or(|allowed| {
                        allowed.contains(&pumpkin_data::entity::EntityType::PLAYER)
                    })
            })
            .map(|equippable| equippable.slot.clone());
        if let Some(slot) = equipment_slot {
            // The equipment lock has to be released before touching the hand again:
            // the off hand lives in the same map, so holding it here would deadlock.
            let current_equipped = inventory
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&slot);
            let gamemode = player.gamemode.load();
            if (current_equipped.has_prevent_armor_change() && gamemode != GameMode::Creative)
                || current_equipped.are_items_and_components_equal(held)
            {
                return;
            }

            let equipped = if held.item_count <= 1 {
                let swapped_to_eq = if gamemode == GameMode::Creative {
                    held.clone()
                } else {
                    held.copy_with_count(1)
                };
                if gamemode != GameMode::Creative || !current_equipped.is_empty() {
                    *held = current_equipped;
                }
                swapped_to_eq
            } else {
                let swapped_to_eq = held.copy_with_count(1);
                held.decrement_unless_creative(gamemode, 1);
                if !current_equipped.is_empty() {
                    inventory.offer(current_equipped, false, player.as_ref());
                }
                swapped_to_eq
            };

            player.enqueue_equipment_change(&slot, &equipped);
            inventory
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .put(&slot, equipped);
            inventory.set_stack_in_hand(hand, held.clone());
            player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send_content_updates();
        }
    }

    fn should_continue_use_after_fish_event(
        server: &Arc<Server>,
        player: &Arc<Player>,
        hand: Hand,
        item_for_use: &Item,
    ) -> bool {
        if item_for_use.id != Item::FISHING_ROD.id {
            return true;
        }

        // TODO: Apply fishing rod durability on retrieval based on catch type.
        let mut fish_event = PlayerFishEvent::new(
            player.clone(),
            None,
            uuid::Uuid::nil(),
            String::new(),
            PlayerFishState::Fishing,
            hand,
            0,
        );
        fish_event = server.plugin_manager.fire_blocking(server, fish_event);
        !fish_event.cancelled
    }
}
