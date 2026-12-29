use pumpkin_plugin_api::{
    Context, GameRule, Plugin, PluginMetadata, Result, Server,
    events::{EventHandler, EventPriority, EventRef, PlayerChatEvent},
    host::{
        common::{BlockPos, NbtTag, NbtTree},
        item_stack::ItemStack,
        logging,
        sounds::{Sound, SoundCategory},
        world::BlockFlags,
        world::HeightmapType,
        world::WorldDifficulty,
    },
    register_plugin,
    scheduler::schedule_delayed_task,
};

/// Events added since the release must not keep a plugin that registers any from loading.
struct ReleasedHandler;
impl EventHandler<PlayerChatEvent> for ReleasedHandler {
    async fn handle(&self, _server: Server, _event: EventRef<'_, PlayerChatEvent>) {}
}

struct Probe;
impl Plugin for Probe {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "releasedprobe".into(),
            version: "1.0.0".into(),
            authors: vec![],
            description: "Released contract probe".into(),
            dependencies: vec![],
            permissions: vec![],
        }
    }

    async fn on_load(&self, context: Context) -> Result<()> {
        use pumpkin_plugin_api::host::gametest;
        context.register_event_handler::<PlayerChatEvent, _>(
            ReleasedHandler,
            EventPriority::Normal,
            true,
        );
        let registration = gametest::register("legacy", "test", gametest::TestCallbackId { id: 0 });
        if registration.err().as_deref() != Some("gametest.register not implemented") {
            return Err("legacy GameTest registration result changed".into());
        }
        let server = context.get_server();
        let limit = server.get_max_players();
        let enabled = server.get_datapack_manager().is_enabled("vanilla");
        let worlds = server.get_all_worlds();
        for world in server.get_all_worlds() {
            for player in pumpkin_plugin_api::host::player::get_world_players(world) {
                player.send_system_message(
                    pumpkin_plugin_api::host::text::TextComponent::text("legacy"),
                    false,
                );
            }
        }
        let world = &worlds[0];
        if world.get_id() != world.get_name() {
            return Err("world ID no longer aliases the storage name".into());
        }
        let ns = "releasedprobe";
        let key = "test";
        world.set_custom_data(
            ns,
            key,
            &NbtTree {
                root: 0,
                tags: vec![NbtTag::Int(42)],
            },
        );
        if !world.has_custom_data(ns, key)
            || !world.get_custom_data(ns, key).is_some_and(|data| {
                matches!(data.tags.get(data.root as usize), Some(NbtTag::Int(42)))
            })
        {
            return Err("legacy NBT did not round-trip".into());
        }
        world.remove_custom_data(ns, key);
        let rule = GameRule::BlockDrops;
        let drops = world
            .get_game_rule_bool(rule)
            .ok_or("missing block drops rule")?;
        world.set_game_rule_bool(rule, !drops);
        if world.get_game_rule_bool(rule) != Some(!drops) {
            return Err("legacy rule setter failed".into());
        }
        world.set_game_rule_bool(rule, drops);
        let difficulty = world.get_difficulty();
        let target = if difficulty == WorldDifficulty::Hard {
            WorldDifficulty::Easy
        } else {
            WorldDifficulty::Hard
        };
        world.set_difficulty(target);
        let observed = world.get_difficulty();
        world.set_difficulty(difficulty);
        if observed != target {
            return Err("legacy difficulty did not round-trip".into());
        }
        // Ticks can run between two guest imports, including during plugin startup.
        let clock = GameRule::AdvanceTime;
        let advancing = world
            .get_game_rule_bool(clock)
            .ok_or("missing clock rule")?;
        world.set_game_rule_bool(clock, false);
        let time = world.get_time_of_day();
        world.set_time_of_day(u64::MAX);
        let restored_bits = world.get_time_of_day();
        world.set_time_of_day(time);
        world.set_game_rule_bool(clock, advancing);
        if restored_bits != u64::MAX {
            return Err("legacy clock lost its high bit".into());
        }
        let world_id = world.get_uuid();
        let rain = world.get_weather_duration();
        let dimension = world.get_dimension();
        let border = worlds[0].get_world_border();
        let chunk = worlds[0].get_chunk_at_async(-3, 1).await;
        if !worlds[0].is_chunk_loaded(-3, 1) {
            return Err("legacy lookup missed the loaded chunk".into());
        }
        let loaded = worlds[0]
            .load_chunk(-3, 1, false)
            .await
            .ok_or("legacy load failed")?;
        // A chunk handle does not keep the chunk loaded across later awaits.
        let x = chunk.get_x();
        let z = chunk.get_z();
        if loaded.get_x() != x || loaded.get_z() != z {
            return Err("legacy chunk handles disagree".into());
        }
        drop(chunk);
        let pos = BlockPos {
            x: -48,
            y: world.get_max_y(),
            z: 16,
        };
        world.set_block_light(pos, u8::MAX);
        let state = world.get_block_state(pos);
        if !state.is_air
            || state.id != world.get_block_state_id(pos)
            || state.block_id != world.get_block_id(pos)
            || world.get_block(pos).id != state.block_id
        {
            return Err("legacy missing cell was not air".into());
        }
        if world.get_motion_blocking_height(-48, 16)
            != world.get_heightmap_height(HeightmapType::MotionBlocking, -48, 16)
            || world.get_block_light(pos) != 0
        {
            return Err("legacy terrain adapters disagree".into());
        }
        let point = (-47.5, 200., 16.5);
        world.play_sound(Sound::AmbientCave, SoundCategory::Master, point, 0.5, 1.);
        world.play_sound_with_seed(
            Sound::AmbientCave,
            SoundCategory::Master,
            point,
            0.5,
            1.,
            17,
        );
        let item = world
            .drop_item(point, ItemStack::new("minecraft:stone", 2))
            .await;
        let id = item.get_id();
        let found = world
            .get_entity_by_id(id as i32)
            .ok_or("missing legacy drop")?;
        let drops = world
            .get_block_drops(pos, Some(ItemStack::new("minecraft:stone", 1)), Some(found))
            .await;
        if !drops.is_empty()
            || item.get_id() != id
            || world
                .set_block_by_name(pos, "pumpkin:missing".into(), BlockFlags::empty())
                .await
        {
            return Err("legacy block or item transfer failed".into());
        }
        if item.is_living()
            || item.is_mob()
            || item.get_remaining_air() != 0
            || item.get_item_stack().is_none()
            || !item.set_pickup_delay(42)
            || item.get_pickup_delay() != Some(42)
        {
            return Err("legacy dropped item query failed".into());
        }
        item.set_on_fire(true);
        if !item.has_visual_fire() || item.is_dead() {
            return Err("legacy entity state failed".into());
        }
        item.set_visual_fire(false);
        item.remove();
        if item.has_visual_fire() || !item.is_dead() {
            return Err("legacy entity removal failed".into());
        }
        use pumpkin_plugin_api::host::{entity_types::EntityType, world::EquipmentSlot};
        let pig = world
            .spawn_entity(EntityType::Pig, (-46.5, 200., 16.5))
            .await;
        let animal = pig.as_living().ok_or("missing legacy living view")?;
        let max = animal.get_max_health();
        animal.set_health(max + 1.);
        animal
            .set_equipment(
                EquipmentSlot::MainHand,
                Some(ItemStack::new("minecraft:stone", 2)),
            )
            .await;
        if animal.get_health() != max + 1.
            || !animal.is_mob()
            || animal
                .get_equipment(EquipmentSlot::MainHand)
                .ok_or("missing legacy equipment")?
                .get_count()
                .await
                != 2
        {
            return Err("legacy living adapter failed".into());
        }
        use pumpkin_plugin_api::host::status_effect::{StatusEffectInstance, StatusEffectType};
        let speed = StatusEffectInstance {
            effect_type: StatusEffectType::Speed,
            duration: u32::MAX,
            amplifier: 0,
            ambient: false,
            show_particles: false,
            show_icon: false,
        };
        animal.add_effect(speed).await;
        if animal
            .get_effect(StatusEffectType::Speed)
            .ok_or("missing legacy effect")?
            .duration
            != 0
        {
            return Err("legacy infinite effect changed".into());
        }
        animal.reset_all_attributes();
        if animal.has_effect(StatusEffectType::Speed) {
            return Err("legacy effect reset failed".into());
        }
        let mob = animal.as_mob().ok_or("missing legacy mob")?;
        mob.set_ai_disabled(true);
        struct InactiveGoal;
        impl pumpkin_plugin_api::ai::AiGoal for InactiveGoal {}
        let goal = pumpkin_plugin_api::ai::register_ai_goal(InactiveGoal);
        mob.add_custom_ai_goal(1, goal);
        mob.clear_ai_goals().await;
        mob.set_freeze_ticks(23);
        mob.stop_navigation();
        if !mob.has_reached_destination() || !mob.is_ai_disabled() || pig.get_freeze_ticks() != 23 {
            return Err("legacy mob state not shared".into());
        }
        pig.remove();
        drop(loaded);
        drop(worlds);
        let size = border.get_size();
        logging::log(
            logging::Level::Info,
            &format!(
                "releasedprobe limit={limit} vanilla={enabled} diameter={size} chunk={x},{z} world={dimension}/{}/{} rain={rain}",
                world_id.high, world_id.low
            ),
        );
        schedule_delayed_task(1, |server| async move {
            let limit = server.get_max_players();
            logging::log(
                logging::Level::Info,
                &format!("releasedprobe task limit={limit}"),
            );
        });
        Ok(())
    }
}
register_plugin!(Probe);
