use crate::entity::EntityBase;
use crate::entity::player::Player;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::effect::StatusEffect;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::GameMode;
use rand::RngExt;
use std::sync::atomic::{AtomicI32, Ordering};

pub const MAX_AIR: i32 = 300;
pub const AIR_RECOVERY_RATE: i32 = 4;
pub const AIR_DEPLETION_RATE: i32 = 1;
pub const DROWNING_INTERVAL: i32 = 20;
pub const DROWNING_DAMAGE: f32 = 2.0;

pub struct BreathManager {
    pub air_supply: AtomicI32,
    pub drowning_tick: AtomicI32,
}

impl Default for BreathManager {
    fn default() -> Self {
        Self {
            air_supply: AtomicI32::new(MAX_AIR),
            drowning_tick: AtomicI32::new(0),
        }
    }
}

impl BreathManager {
    pub fn tick(&self, player: &Player) {
        // Preserve the air restored on death while the player waits to respawn underwater.
        if player.living_entity.health.load() <= 0.0 {
            return;
        }

        let mode = player.gamemode.load();

        if matches!(mode, GameMode::Creative | GameMode::Spectator) {
            if self.air_supply.load(Ordering::Relaxed) != MAX_AIR {
                self.air_supply.store(MAX_AIR, Ordering::Relaxed);
                self.send_air_supply(player);
            }
            self.drowning_tick.store(0, Ordering::Relaxed);
            return;
        }

        if !player.world().level_info.load().game_rules.drowning_damage {
            return;
        }

        if player
            .living_entity
            .has_effect(&StatusEffect::WATER_BREATHING)
        {
            if self.air_supply.swap(MAX_AIR, Ordering::Relaxed) != MAX_AIR {
                self.send_air_supply(player);
            }
            self.drowning_tick.store(0, Ordering::Relaxed);
            return;
        }

        let in_water = player.get_entity().is_submerged_in_water();
        let prev = self.air_supply.load(Ordering::Relaxed);

        if in_water {
            // Vanilla `LivingEntity.updatePlayerIdleAirSupply` (26.4): while submerged the air
            // supply decreases by one every tick unless a random roll against the entity's
            // oxygen bonus succeeds. The `oxygen_bonus` attribute is fed by the Respiration
            // enchantment (vanilla `EnchantmentHelper::runIterationOnItem`; pumpkin applies it
            // through the equipment attribute pipeline). The same distribution is used for mobs
            // in `mob_decrease_air_supply`, so players and mobs share the behaviour.
            let mut new_air = prev;
            let oxygen_bonus = player
                .living_entity
                .get_attribute_value(&Attributes::OXYGEN_BONUS);
            if prev > 0 {
                let skip_depletion =
                    oxygen_bonus > 0.0 && rand::rng().random::<f64>() < 1.0 / (oxygen_bonus + 1.0);
                if !skip_depletion {
                    new_air = (prev - AIR_DEPLETION_RATE).max(0);
                }
            }
            if new_air != prev {
                let server = player.world().server.upgrade();
                if let Some(server) = server {
                    let mut event = crate::plugin::api::events::entity::entity_air_change::EntityAirChangeEvent::new(
                        player.entity_id(),
                        new_air,
                    );
                    event = server.plugin_manager.fire_blocking(&server, event);
                    if event.cancelled || player.living_entity.health.load() <= 0.0 {
                        return;
                    }
                    new_air = event.amount.clamp(0, MAX_AIR);
                }
                self.air_supply.store(new_air, Ordering::Relaxed);
                self.send_air_supply(player);
            }

            if new_air <= 0 {
                let t = self.drowning_tick.fetch_add(1, Ordering::Relaxed) + 1;

                if t >= DROWNING_INTERVAL {
                    self.drowning_tick.store(0, Ordering::Relaxed);
                    player
                        .living_entity
                        .damage(player, DROWNING_DAMAGE, DamageType::DROWN);
                }
            }
        } else {
            let mut new_air = (prev + AIR_RECOVERY_RATE).min(MAX_AIR);
            if new_air != prev {
                let server = player.world().server.upgrade();
                if let Some(server) = server {
                    let mut event = crate::plugin::api::events::entity::entity_air_change::EntityAirChangeEvent::new(
                        player.entity_id(),
                        new_air,
                    );
                    event = server.plugin_manager.fire_blocking(&server, event);
                    if event.cancelled || player.living_entity.health.load() <= 0.0 {
                        return;
                    }
                    new_air = event.amount.clamp(0, MAX_AIR);
                }
                self.air_supply.store(new_air, Ordering::Relaxed);
                self.send_air_supply(player);
            }
            self.drowning_tick.store(0, Ordering::Relaxed);
        }
    }

    pub fn send_air_supply(&self, player: &Player) {
        let air = self.air_supply.load(Ordering::Relaxed).clamp(0, MAX_AIR);

        let mut bedrock_meta =
            pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList::new();
        bedrock_meta.set(
            pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::AIR_SUPPLY,
            pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Short(air as i16),
        );

        player.get_entity().set_synced_data(
            pumpkin_data::tracked_data::entity::DATA_AIR_SUPPLY_ID,
            VarInt(air),
        );
        player.get_entity().send_bedrock_actor_data(&bedrock_meta);
    }

    pub fn reset(&self, player: &Player) {
        self.air_supply.store(MAX_AIR, Ordering::Relaxed);
        self.send_air_supply(player);
        self.drowning_tick.store(0, Ordering::Relaxed);
    }
}
