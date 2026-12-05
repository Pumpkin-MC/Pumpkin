use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use uuid::Uuid;

use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::EnvironmentAttribute;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::Sound;
use pumpkin_util::difficulty::Difficulty;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use crate::entity::EntityBase;
use crate::entity::mob::raider::create_ominous_banner;
use crate::entity::player::Player;
use crate::entity::r#type::from_type;
use crate::world::World;
use crate::world::bossbar::{Bossbar, BossbarColor, BossbarDivisions};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RaidStatus {
    Ongoing,
    Victory,
    Loss,
    Stopped,
}

impl RaidStatus {
    #[must_use]
    pub const fn get_serialized_name(self) -> &'static str {
        match self {
            Self::Ongoing => "ongoing",
            Self::Victory => "victory",
            Self::Loss => "loss",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RaiderType {
    Vindicator,
    Evoker,
    Pillager,
    Witch,
    Ravager,
}

impl RaiderType {
    pub const VALUES: [Self; 5] = [
        Self::Vindicator,
        Self::Evoker,
        Self::Pillager,
        Self::Witch,
        Self::Ravager,
    ];

    #[must_use]
    pub const fn entity_type(self) -> &'static EntityType {
        match self {
            Self::Vindicator => &EntityType::VINDICATOR,
            Self::Evoker => &EntityType::EVOKER,
            Self::Pillager => &EntityType::PILLAGER,
            Self::Witch => &EntityType::WITCH,
            Self::Ravager => &EntityType::RAVAGER,
        }
    }

    #[must_use]
    pub const fn spawns_per_wave(self) -> &'static [i32; 8] {
        match self {
            Self::Vindicator => &[0, 0, 2, 0, 1, 4, 2, 5],
            Self::Evoker => &[0, 0, 0, 0, 0, 1, 1, 2],
            Self::Pillager => &[0, 4, 3, 3, 4, 4, 4, 2],
            Self::Witch => &[0, 0, 0, 0, 3, 0, 0, 1],
            Self::Ravager => &[0, 0, 0, 1, 0, 1, 0, 2],
        }
    }
}

pub struct Raid {
    pub id: i32,
    pub center: BlockPos,
    pub status: RaidStatus,
    pub active: bool,
    pub started: bool,
    pub ticks_active: u64,
    pub raid_omen_level: i32,
    pub groups_spawned: i32,
    pub num_groups: i32,
    pub raid_cooldown_ticks: i32,
    pub post_raid_ticks: i32,
    pub celebration_ticks: u32,
    pub total_health: f32,
    pub bossbar: Bossbar,
    pub group_to_leader_map: HashMap<i32, Uuid>,
    pub group_raider_map: HashMap<i32, HashSet<Uuid>>,
    pub heroes_of_the_village: HashSet<Uuid>,
    pub players_in_raid: HashSet<Uuid>,
    pub wave_spawn_pos: Option<BlockPos>,
}

impl Raid {
    pub const VALID_RAID_RADIUS: f64 = 96.0;
    pub const VALID_RAID_RADIUS_SQR: f64 = 9216.0;
    pub const RAID_REMOVAL_THRESHOLD_SQR: f64 = 12544.0;
    pub const MAX_RAID_OMEN_LEVEL: i32 = 5;

    #[must_use]
    pub fn new(id: i32, center: BlockPos, difficulty: Difficulty) -> Self {
        let mut bossbar = Bossbar::new(TextComponent::translate("event.minecraft.raid", []));
        bossbar.color = BossbarColor::Red;
        bossbar.division = BossbarDivisions::Notches10;
        bossbar.health = 0.0;

        let num_groups = Self::get_num_groups(difficulty);

        Self {
            id,
            center,
            status: RaidStatus::Ongoing,
            active: true,
            started: false,
            ticks_active: 0,
            raid_omen_level: 0,
            groups_spawned: 0,
            num_groups,
            raid_cooldown_ticks: 300,
            post_raid_ticks: 0,
            celebration_ticks: 0,
            total_health: 0.0,
            bossbar,
            group_to_leader_map: HashMap::new(),
            group_raider_map: HashMap::new(),
            heroes_of_the_village: HashSet::new(),
            players_in_raid: HashSet::new(),
            wave_spawn_pos: None,
        }
    }

    #[must_use]
    pub const fn get_num_groups(difficulty: Difficulty) -> i32 {
        match difficulty {
            Difficulty::Peaceful => 0,
            Difficulty::Easy => 3,
            Difficulty::Normal => 5,
            Difficulty::Hard => 7,
        }
    }

    #[must_use]
    pub const fn is_over(&self) -> bool {
        self.is_victory() || self.is_loss()
    }

    #[must_use]
    pub const fn is_stopped(&self) -> bool {
        matches!(self.status, RaidStatus::Stopped)
    }

    #[must_use]
    pub const fn is_victory(&self) -> bool {
        matches!(self.status, RaidStatus::Victory)
    }

    #[must_use]
    pub const fn is_loss(&self) -> bool {
        matches!(self.status, RaidStatus::Loss)
    }

    #[must_use]
    pub const fn is_started(&self) -> bool {
        self.started
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[must_use]
    pub const fn get_groups_spawned(&self) -> i32 {
        self.groups_spawned
    }

    #[must_use]
    pub const fn get_raid_omen_level(&self) -> i32 {
        self.raid_omen_level
    }

    pub fn set_raid_omen_level(&mut self, level: i32) {
        self.raid_omen_level = level.clamp(0, Self::MAX_RAID_OMEN_LEVEL);
    }

    #[must_use]
    pub const fn has_more_waves(&self) -> bool {
        if self.has_bonus_wave() {
            !self.has_spawned_bonus_wave()
        } else {
            !self.is_final_wave()
        }
    }

    #[must_use]
    pub const fn is_final_wave(&self) -> bool {
        self.groups_spawned == self.num_groups
    }

    #[must_use]
    pub const fn has_bonus_wave(&self) -> bool {
        self.raid_omen_level > 1
    }

    #[must_use]
    pub const fn has_spawned_bonus_wave(&self) -> bool {
        self.groups_spawned > self.num_groups
    }

    #[must_use]
    pub fn should_spawn_bonus_group(&self) -> bool {
        self.is_final_wave() && self.get_total_raiders_alive() == 0 && self.has_bonus_wave()
    }

    #[must_use]
    pub fn should_spawn_group(&self) -> bool {
        self.raid_cooldown_ticks == 0
            && (self.groups_spawned < self.num_groups || self.should_spawn_bonus_group())
            && self.get_total_raiders_alive() == 0
    }

    #[must_use]
    pub fn get_total_raiders_alive(&self) -> usize {
        self.group_raider_map.values().map(HashSet::len).sum()
    }

    #[must_use]
    pub fn get_all_raiders(&self) -> HashSet<Uuid> {
        let mut set = HashSet::new();
        for wave_set in self.group_raider_map.values() {
            set.extend(wave_set);
        }
        set
    }

    pub fn stop(&mut self, world: &World) {
        self.active = false;
        self.status = RaidStatus::Stopped;
        for uuid in self.group_raider_map.values().flatten() {
            if let Some(member) = world.get_entity_by_uuid(*uuid) {
                Self::clear_membership(self.id, member.as_ref());
            }
        }
        self.remove_all_players(world);
    }

    fn clear_membership(raid_id: i32, member: &dyn EntityBase) {
        if let Some(raider) = member.get_mob().and_then(|mob| mob.as_raider()) {
            let _ = raider
                .get_raider_data()
                .raid_id
                .compare_exchange(Some(raid_id), None);
        }
    }

    pub fn remove_all_players(&mut self, world: &World) {
        let players = world.players.load();
        for player in players.iter() {
            if self.players_in_raid.contains(&player.gameprofile.id) {
                player.remove_bossbar(self.bossbar.uuid);
            }
        }
        self.players_in_raid.clear();
    }

    /// `omen_amplifier` is the amplifier of the player's Raid Omen, if they have one.
    /// Returns whether the omen counts as triggering the raid.
    pub fn absorb_raid_omen(&mut self, omen_amplifier: Option<u8>) -> bool {
        let Some(amplifier) = omen_amplifier else {
            return false;
        };
        self.raid_omen_level =
            (self.raid_omen_level + i32::from(amplifier) + 1).clamp(0, Self::MAX_RAID_OMEN_LEVEL);
        self.groups_spawned == 0
    }

    pub fn add_hero_of_the_village(&mut self, killer_uuid: Uuid) {
        self.heroes_of_the_village.insert(killer_uuid);
    }

    const fn get_default_num_spawns(
        &self,
        raider_type: RaiderType,
        wave: i32,
        is_bonus_wave: bool,
    ) -> i32 {
        let spawns = raider_type.spawns_per_wave();
        if is_bonus_wave {
            spawns[self.num_groups as usize]
        } else {
            spawns[wave as usize]
        }
    }

    fn get_potential_bonus_spawns(
        raider_type: RaiderType,
        wave: i32,
        difficulty: Difficulty,
        is_bonus_wave: bool,
    ) -> i32 {
        let is_easy = difficulty == Difficulty::Easy;
        let is_normal = difficulty == Difficulty::Normal;
        let bonus_spawns = match raider_type {
            RaiderType::Vindicator | RaiderType::Pillager => {
                if is_easy {
                    rand::random::<u32>() % 2
                } else if is_normal {
                    1
                } else {
                    2
                }
            }
            RaiderType::Evoker => 0,
            RaiderType::Witch => u32::from(!(is_easy || wave <= 2 || wave == 4)),
            RaiderType::Ravager => u32::from(!is_easy && is_bonus_wave),
        };
        if bonus_spawns > 0 {
            (rand::random::<u32>() % (bonus_spawns + 1)) as i32
        } else {
            0
        }
    }

    pub fn spawn_group(&mut self, world: &Arc<World>, pos: BlockPos) {
        let mut leader_set = false;
        let group_number = self.groups_spawned + 1;
        self.total_health = 0.0;
        let is_bonus_group = self.should_spawn_bonus_group();

        let difficulty = world.level_info.load().difficulty;

        for raider_type in RaiderType::VALUES {
            let num_spawns = self.get_default_num_spawns(raider_type, group_number, is_bonus_group)
                + Self::get_potential_bonus_spawns(
                    raider_type,
                    group_number,
                    difficulty,
                    is_bonus_group,
                );
            let mut ravagers_spawned = 0;

            for _ in 0..num_spawns {
                let uuid = Uuid::new_v4();
                let spawn_pos = Vector3::new(
                    f64::from(pos.0.x) + 0.5,
                    f64::from(pos.0.y) + 1.0,
                    f64::from(pos.0.z) + 0.5,
                );
                let entity_base = from_type(raider_type.entity_type(), spawn_pos, world, uuid);

                if let Some(mob) = entity_base.get_mob()
                    && let Some(raider) = mob.as_raider()
                {
                    if !leader_set && raider.can_be_leader() {
                        raider.set_patrol_leader(true);
                        mob.get_mob_entity().set_item_slot_and_drop_when_killed(
                            &EquipmentSlot::HEAD,
                            create_ominous_banner(),
                        );
                        self.group_to_leader_map.insert(group_number, uuid);
                        leader_set = true;
                    }
                    raider.set_wave(group_number);
                    raider.set_can_join_raid(true);
                    raider.apply_raid_buffs(group_number, false);
                }

                self.join_raid(group_number, uuid, &entity_base);
                world.spawn_entity_non_save(entity_base.clone());

                if *raider_type.entity_type() == EntityType::RAVAGER {
                    let mut riding_type: Option<&'static EntityType> = None;
                    if group_number == Self::get_num_groups(Difficulty::Normal) {
                        riding_type = Some(&EntityType::PILLAGER);
                    } else if group_number >= Self::get_num_groups(Difficulty::Hard) {
                        if ravagers_spawned == 0 {
                            riding_type = Some(&EntityType::EVOKER);
                        } else {
                            riding_type = Some(&EntityType::VINDICATOR);
                        }
                    }
                    ravagers_spawned += 1;

                    if let Some(riding_type) = riding_type {
                        let rider_uuid = Uuid::new_v4();
                        let rider_base = from_type(riding_type, spawn_pos, world, rider_uuid);
                        if let Some(mob) = rider_base.get_mob()
                            && let Some(raider) = mob.as_raider()
                        {
                            raider.set_wave(group_number);
                            raider.set_can_join_raid(true);
                            raider.apply_raid_buffs(group_number, false);
                        }
                        self.join_raid(group_number, rider_uuid, &rider_base);
                        world.spawn_entity_non_save(rider_base);
                    }
                }
            }
        }

        self.wave_spawn_pos = None;
        self.groups_spawned += 1;
        self.update_bossbar(world);
    }

    pub fn join_raid(&mut self, wave: i32, uuid: Uuid, entity_base: &Arc<dyn EntityBase>) {
        let joined = self.group_raider_map.entry(wave).or_default().insert(uuid);
        if let Some(raider) = entity_base.get_mob().and_then(|mob| mob.as_raider()) {
            let data = raider.get_raider_data();
            data.raid_id.store(Some(self.id));
            raider.set_wave(wave);
            if joined {
                raider.set_can_join_raid(true);
                data.ticks_outside_raid.store(0, Relaxed);
            }
        }

        if joined && let Some(living) = entity_base.get_living_entity() {
            self.total_health += living.health.load();
        }
    }

    #[must_use]
    pub fn find_random_spawn_pos(&self, max_tries: usize) -> Option<BlockPos> {
        let seconds_remaining = self.raid_cooldown_ticks / 20;
        let how_far = 0.22 * (seconds_remaining as f32) - 0.24;
        let start_angle = rand::random::<f32>() * std::f32::consts::PI * 2.0;

        for i in 0..max_tries {
            let angle = start_angle + std::f32::consts::PI * (i as f32) / 8.0;
            let spawn_x = self.center.0.x
                + ((angle.cos() * 32.0 * how_far) as i32)
                + (rand::random::<i32>().rem_euclid(3)) * (how_far as i32);
            let spawn_z = self.center.0.z
                + ((angle.sin() * 32.0 * how_far) as i32)
                + (rand::random::<i32>().rem_euclid(3)) * (how_far as i32);
            let spawn_y = self.center.0.y;

            if (spawn_y - self.center.0.y).abs() <= 96 {
                let spawn_pos = BlockPos(Vector3::new(spawn_x, spawn_y, spawn_z));
                return Some(spawn_pos);
            }
        }
        None
    }

    pub fn play_sound(&self, world: &World, pos: BlockPos) {
        let sound_pos = pos.to_centered_f64();
        world.play_sound_fine(
            Sound::EventRaidHorn,
            pumpkin_data::sound::SoundCategory::Neutral,
            &sound_pos,
            64.0,
            1.0,
        );
    }

    pub fn update_players(&mut self, world: &World) {
        let center_f64 = self.center.to_f64();
        let players = world.players.load();
        let nearby_players: HashSet<Uuid> = players
            .iter()
            .filter(|player| {
                let pos = player.get_entity().pos.load();
                pos.squared_distance_to_vec(&center_f64) <= Self::VALID_RAID_RADIUS_SQR
            })
            .map(|player| player.gameprofile.id)
            .collect();

        for player in players.iter() {
            let id = player.gameprofile.id;
            let was_in = self.players_in_raid.contains(&id);
            let is_in = nearby_players.contains(&id);

            if !was_in && is_in {
                player.send_bossbar(&self.bossbar);
                self.players_in_raid.insert(id);
            } else if was_in && !is_in {
                player.remove_bossbar(self.bossbar.uuid);
                self.players_in_raid.remove(&id);
            }
        }
    }

    pub fn update_living_raiders(&mut self, world: &World) {
        let center_f64 = self.center.to_f64();
        let entities = world.entities.load();

        for (&wave, raiders) in &mut self.group_raider_map {
            let mut wave_dead = Vec::new();
            for &raider_uuid in raiders.iter() {
                let entity = entities
                    .iter()
                    .find(|e| e.get_entity().entity_uuid == raider_uuid);

                match entity {
                    Some(e) => {
                        let living = e.get_living_entity();
                        let pos = e.get_entity().block_pos.load();
                        let dist_sq = pos.to_f64().squared_distance_to_vec(&center_f64);
                        if living.is_none_or(|living| !living.is_alive())
                            || dist_sq >= Self::RAID_REMOVAL_THRESHOLD_SQR
                            || e.get_mob()
                                .and_then(|mob| mob.as_raider())
                                .is_some_and(|raider| raider.idled_outside_raid(world))
                        {
                            self.total_health -= living.map_or(0.0, |living| living.health.load());
                            Self::clear_membership(self.id, e.as_ref());
                            wave_dead.push(raider_uuid);
                        }
                    }
                    None => {
                        wave_dead.push(raider_uuid);
                    }
                }
            }

            for uuid in wave_dead {
                raiders.remove(&uuid);
                if self.group_to_leader_map.get(&wave) == Some(&uuid) {
                    self.group_to_leader_map.remove(&wave);
                }
            }
        }
    }

    pub fn update_bossbar(&mut self, world: &World) {
        let living_health = self.get_health_of_living_raiders(world);
        let progress = if self.total_health > 0.0 {
            (living_health / self.total_health).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.bossbar.health = progress;

        let players = world.players.load();
        for player in players.iter() {
            if self.players_in_raid.contains(&player.gameprofile.id) {
                player.update_bossbar_health(&self.bossbar.uuid, self.bossbar.health);
                player.update_bossbar_title(&self.bossbar.uuid, self.bossbar.title.clone());
            }
        }
    }

    fn update_celebration_bossbar(&mut self, world: &World) {
        let victory = self.is_victory();
        let title = TextComponent::translate(
            if victory {
                "event.minecraft.raid.victory.full"
            } else {
                "event.minecraft.raid.defeat.full"
            },
            [],
        );
        let reset_progress = victory && self.bossbar.health != 0.0;
        let rename = self.bossbar.title != title;
        if !reset_progress && !rename {
            return;
        }

        if reset_progress {
            self.bossbar.health = 0.0;
        }
        self.bossbar.title = title;
        for player in world.players.load().iter() {
            if self.players_in_raid.contains(&player.gameprofile.id) {
                if reset_progress {
                    player.update_bossbar_health(&self.bossbar.uuid, 0.0);
                }
                if rename {
                    player.update_bossbar_title(&self.bossbar.uuid, self.bossbar.title.clone());
                }
            }
        }
    }

    #[must_use]
    pub fn get_health_of_living_raiders(&self, world: &World) -> f32 {
        let mut health = 0.0;
        for raiders in self.group_raider_map.values() {
            for &uuid in raiders {
                if let Some(e) = world.get_entity_by_uuid(uuid)
                    && let Some(living) = e.get_living_entity()
                {
                    health += living.health.load();
                }
            }
        }
        health
    }

    /// Move to the nearest village section in the five-section cube around the old center.
    fn find_village_center(&self, world: &World) -> Option<BlockPos> {
        if world.is_village(&self.center) {
            return Some(self.center);
        }
        // A village section is at most one section from an occupied village POI.
        if !world.is_close_to_village(&self.center, 3) {
            return None;
        }
        let origin = pumpkin_world::poi::SectionPos::of(&self.center);
        BlockPos::between_closed_coords(-2, -2, -2, 2, 2, 2)
            .map(|offset| {
                BlockPos::new(
                    (origin.x + offset.0.x) * 16 + 8,
                    (origin.y + offset.0.y) * 16 + 8,
                    (origin.z + offset.0.z) * 16 + 8,
                )
            })
            .filter(|center| world.is_village(center))
            .min_by_key(|center| self.center.squared_distance(center))
    }

    #[allow(clippy::too_many_lines)]
    pub fn tick(&mut self, world: &Arc<World>) {
        if self.is_stopped() {
            return;
        }

        if self.status == RaidStatus::Ongoing {
            if world.level_info.load().difficulty == Difficulty::Peaceful {
                self.stop(world);
                return;
            }

            let loaded = world.level.is_chunk_loaded(&self.center.chunk_position());
            if self.active != loaded {
                self.active = loaded;
                if loaded {
                    self.update_players(world);
                } else {
                    self.remove_all_players(world);
                }
            }
            if !self.active {
                return;
            }
            if let Some(center) = self.find_village_center(world) {
                self.center = center;
            } else if self.groups_spawned > 0 {
                self.status = RaidStatus::Loss;
            } else {
                self.stop(world);
                return;
            }

            self.ticks_active += 1;
            if self.ticks_active >= 48000 {
                self.stop(world);
                return;
            }

            let raiders_alive = self.get_total_raiders_alive();
            if raiders_alive == 0 && self.has_more_waves() {
                if self.raid_cooldown_ticks <= 0 {
                    if self.groups_spawned > 0 {
                        self.raid_cooldown_ticks = 300;
                        self.bossbar.title = TextComponent::translate("event.minecraft.raid", []);
                    }
                } else {
                    if self.wave_spawn_pos.is_none() && self.raid_cooldown_ticks % 5 == 0 {
                        self.wave_spawn_pos = self.find_random_spawn_pos(8);
                    }

                    if self.raid_cooldown_ticks == 300 || self.raid_cooldown_ticks % 20 == 0 {
                        self.update_players(world);
                    }

                    self.raid_cooldown_ticks -= 1;
                    self.bossbar.health =
                        ((300 - self.raid_cooldown_ticks) as f32 / 300.0).clamp(0.0, 1.0);
                }
            }

            if self.ticks_active.is_multiple_of(20) {
                self.update_players(world);
                self.update_living_raiders(world);
                let alive = self.get_total_raiders_alive();
                if alive > 0 && alive <= 2 {
                    self.bossbar.title = TextComponent::translate(
                        "event.minecraft.raid.raiders_remaining",
                        [TextComponent::text(alive.to_string())],
                    );
                } else {
                    self.bossbar.title = TextComponent::translate("event.minecraft.raid", []);
                }
                self.update_bossbar(world);
            }

            while self.should_spawn_group() {
                let spawn_pos = self
                    .wave_spawn_pos
                    .or_else(|| self.find_random_spawn_pos(20))
                    .unwrap_or(self.center);

                self.started = true;
                self.spawn_group(world, spawn_pos);
                self.play_sound(world, spawn_pos);
            }

            let raiders_alive = self.get_total_raiders_alive();
            if self.is_started() && !self.has_more_waves() && raiders_alive == 0 {
                if self.post_raid_ticks < 40 {
                    self.post_raid_ticks += 1;
                } else {
                    self.status = RaidStatus::Victory;
                    let effect = Effect {
                        effect_type: &StatusEffect::HERO_OF_THE_VILLAGE,
                        duration: 48000,
                        amplifier: (self.raid_omen_level - 1).max(0) as u8,
                        ambient: false,
                        show_particles: false,
                        show_icon: true,
                        blend: true,
                    };
                    let players = world.players.load();
                    for player in players.iter() {
                        if self.heroes_of_the_village.contains(&player.gameprofile.id) {
                            player.add_effect(effect.clone());
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Custom,
                                pumpkin_data::statistic::CustomStatistic::RaidWin as i32,
                                1,
                            );
                            player.trigger_advancement(
                                crate::entity::player::advancement::trigger::AdvancementTrigger::HeroOfTheVillage,
                            );
                        }
                    }
                }
            }
        } else if self.is_over() {
            self.celebration_ticks += 1;
            if self.celebration_ticks >= 600 {
                self.stop(world);
                return;
            }

            if self.celebration_ticks.is_multiple_of(20) {
                self.update_players(world);
                self.update_celebration_bossbar(world);
            }
        }
    }
}

#[derive(Default)]
pub struct Raids {
    pub raid_map: HashMap<i32, Raid>,
    pub next_id: i32,
    pub tick_counter: u64,
    /// While the world ticks the raid map outside its lock, queue entities loaded from NBT.
    pub(super) loading_raiders: Option<Vec<Uuid>>,
}

impl World {
    /// Vanilla `Raider.readAdditionalSaveData` rejoins the saved wave without adding health.
    pub(super) fn restore_raid_member(&self, entity: &dyn EntityBase) {
        let Some(raider) = entity.get_mob().and_then(|mob| mob.as_raider()) else {
            return;
        };
        let data = raider.get_raider_data();
        let Some(id) = data.raid_id.load() else {
            return;
        };
        let uuid = entity.get_entity().entity_uuid;
        let mut raids = self
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(loading) = &mut raids.loading_raiders {
            loading.push(uuid);
            return;
        }
        let Some(raid) = raids.get_mut(id) else {
            let _ = data.raid_id.compare_exchange(Some(id), None);
            return;
        };
        let wave = raider.get_wave();
        raid.group_raider_map.entry(wave).or_default().insert(uuid);
        if raider.is_patrol_leader() {
            raid.group_to_leader_map.insert(wave, uuid);
            drop(raids);
            raider
                .get_mob_entity()
                .set_item_slot_and_drop_when_killed(&EquipmentSlot::HEAD, create_ominous_banner());
        }
    }
}

impl Raids {
    /// While the raid map is ticking outside its mutex, newly spawned wave members
    /// already carry their raid ID. Chunk activation resolves saved IDs after this tick.
    pub(crate) fn contains_current_raid(&self, id: i32) -> bool {
        self.loading_raiders.is_some() || self.raid_map.contains_key(&id)
    }

    #[must_use]
    pub fn get(&self, raid_id: i32) -> Option<&Raid> {
        self.raid_map.get(&raid_id)
    }

    pub fn get_mut(&mut self, raid_id: i32) -> Option<&mut Raid> {
        self.raid_map.get_mut(&raid_id)
    }

    #[must_use]
    pub fn get_raid_at(&self, pos: &BlockPos) -> Option<&Raid> {
        self.get_nearby_raid(pos, Raid::VALID_RAID_RADIUS_SQR)
    }

    pub fn get_raid_at_mut(&mut self, pos: &BlockPos) -> Option<&mut Raid> {
        let id = self.get_raid_at(pos)?.id;
        self.get_mut(id)
    }

    #[must_use]
    pub fn get_nearby_raid(&self, pos: &BlockPos, max_dist_sqr: f64) -> Option<&Raid> {
        let pos_f64 = pos.to_f64();
        let mut closest = None;
        let mut closest_dist = max_dist_sqr;

        for raid in self.raid_map.values() {
            let dist = raid.center.to_f64().squared_distance_to_vec(&pos_f64);
            if raid.is_active() && dist < closest_dist {
                closest = Some(raid);
                closest_dist = dist;
            }
        }
        closest
    }

    /// Returns the raid id and whether the omen triggered it, or `None` when no
    /// raid may start (vanilla `Raids.createOrExtendRaid`).
    pub fn create_or_extend_raid(
        &mut self,
        player: &Player,
        raid_position: BlockPos,
        world: &Arc<World>,
        omen_amplifier: Option<u8>,
    ) -> Option<(i32, bool)> {
        if player.is_spectator()
            || !world.level_info.load().game_rules.raids
            || !world
                .environment_attributes()
                .get_value_bool(EnvironmentAttribute::GameplayCanStartRaid, &raid_position)
        {
            return None;
        }
        let raid_center_pos = raid_position;

        let existing_id = self.raid_map.iter().find_map(|(&id, r)| {
            let dist = r
                .center
                .to_f64()
                .squared_distance_to_vec(&raid_center_pos.to_f64());
            (r.is_active() && dist <= Raid::VALID_RAID_RADIUS_SQR).then_some(id)
        });

        // TODO: fire the cancellable `RaidTriggerEvent` before the callers take the raids lock.
        let id = existing_id.unwrap_or_else(|| {
            self.next_id += 1;
            let id = self.next_id;
            self.raid_map.insert(
                id,
                Raid::new(id, raid_center_pos, world.level_info.load().difficulty),
            );
            id
        });
        let raid = self.raid_map.get_mut(&id)?;
        let triggered = (!raid.is_started() || raid.raid_omen_level < Raid::MAX_RAID_OMEN_LEVEL)
            && raid.absorb_raid_omen(omen_amplifier);
        Some((id, triggered))
    }

    pub fn tick(&mut self, world: &Arc<World>) {
        self.tick_counter += 1;

        let raids_enabled = world.level_info.load().game_rules.raids;
        let mut stopped_ids = Vec::new();
        for (&id, raid) in &mut self.raid_map {
            if !raids_enabled {
                raid.stop(world);
            }
            // Like vanilla, a raid that stops during its tick is removed on the next one.
            if raid.is_stopped() {
                stopped_ids.push(id);
            } else {
                raid.tick(world);
            }
        }

        for id in stopped_ids {
            if let Some(mut raid) = self.raid_map.remove(&id) {
                raid.remove_all_players(world);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        Entity,
        ai::test_support,
        mob::{patrol::PatrollingMonster, pillager::PillagerEntity},
    };
    use pumpkin_util::math::vector2::Vector2;

    #[tokio::test]
    async fn raid_relocates_to_occupied_village_sections_then_loses_when_they_are_gone()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::poi_type::PoiType;
        use pumpkin_world::chunk::ChunkData;
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let center = BlockPos::new(8, 72, 8);
        let home = BlockPos::new(56, 72, 8);
        let relocated = BlockPos::new(40, 72, 8);
        let mut raid = Raid::new(1, center, Difficulty::Normal);
        raid.groups_spawned = 1;
        raid.tick(&world);
        assert!(!raid.is_active() && !raid.is_loss());
        for pos in [center, relocated] {
            let chunk = pos.chunk_position();
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        }
        {
            let mut poi = world.portal_poi.lock().map_err(|e| e.to_string())?;
            poi.add_poi(home, PoiType::Home);
            assert_eq!(
                poi.take(&|kind| kind == PoiType::Home, &|_, _| true, home, 1),
                Some(home)
            );
        }
        raid.tick(&world);
        assert_eq!(raid.center, relocated);
        assert!(raid.is_active() && !raid.is_loss());
        world
            .portal_poi
            .lock()
            .map_err(|e| e.to_string())?
            .release(&home);
        raid.tick(&world);
        assert!(raid.is_loss());
        let old_title = raid.bossbar.title.clone();
        raid.bossbar.health = 0.5;
        for _ in 0..19 {
            raid.tick(&world);
        }
        assert_eq!(raid.bossbar.title, old_title);
        raid.tick(&world);
        assert_eq!(
            raid.bossbar.title,
            TextComponent::translate("event.minecraft.raid.defeat.full", [])
        );
        assert_eq!(raid.bossbar.health, 0.5);
        let mut unstarted = Raid::new(2, center, Difficulty::Normal);
        unstarted.tick(&world);
        assert!(unstarted.is_stopped());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn raid_members_and_patrols_observe_their_despawn_distances()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::{Mob, illusioner::IllusionerEntity, raider::Raider};
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = Vector3::new(5.0, 64.0, 5.0);
        let mob = IllusionerEntity::new(Entity::new(world.clone(), pos, &EntityType::ILLUSIONER));
        let member: Arc<dyn EntityBase> = mob.clone();
        world.spawn_entity(member.clone());
        assert!(!mob.requires_custom_persistence() && mob.remove_when_far_away(16384.0));
        mob.set_patrolling(true);
        assert!(!mob.remove_when_far_away(16384.0));
        assert!(mob.remove_when_far_away(16385.0));

        let mut raid = Raid::new(1, BlockPos::floored_v(pos), Difficulty::Normal);
        raid.join_raid(1, mob.get_entity().entity_uuid, &member);
        raid.active = false;
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .raid_map
            .insert(1, raid);
        assert!(!mob.has_active_raid());
        assert!(mob.requires_custom_persistence() && !mob.remove_when_far_away(16385.0));
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .get_mut(1)
            .ok_or("missing raid")?
            .stop(&world);
        assert!(!mob.requires_custom_persistence() && mob.remove_when_far_away(16385.0));
        mob.get_raider_data().raid_id.store(Some(99));
        assert!(!mob.requires_custom_persistence() && mob.remove_when_far_away(16385.0));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn raid_evicts_idle_members_only_after_thirty_outside_village_checks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::{Mob, raider::Raider};
        use pumpkin_data::poi_type::PoiType;
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let center = BlockPos::new(0, 64, 0);
        let pos = Vector3::new(32.0, 64.0, 0.0);
        let mob = PillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::PILLAGER));
        let member: Arc<dyn EntityBase> = mob.clone();
        let uuid = mob.get_entity().entity_uuid;
        world.spawn_entity(member.clone());
        let mut raid = Raid::new(1, center, Difficulty::Normal);
        raid.join_raid(2, uuid, &member);
        raid.group_to_leader_map.insert(2, uuid);
        let living = &mob.get_mob_entity().living_entity;
        let outside = &mob.get_raider_data().ticks_outside_raid;
        living.entity.tick_count.store(600, Relaxed);
        living.no_action_time.store(2401, Relaxed);
        raid.update_living_raiders(&world);
        living.entity.tick_count.store(601, Relaxed);
        living.no_action_time.store(2400, Relaxed);
        raid.update_living_raiders(&world);
        assert_eq!(outside.load(Relaxed), 0);
        living.no_action_time.store(2401, Relaxed);
        for _ in 0..29 {
            raid.update_living_raiders(&world);
        }
        let home = living.entity.block_pos.load();
        {
            let mut poi = world.portal_poi.lock().map_err(|e| e.to_string())?;
            poi.add_poi(home, PoiType::Home);
            assert_eq!(
                poi.take(&|kind| kind == PoiType::Home, &|_, _| true, home, 1),
                Some(home)
            );
        }
        raid.update_living_raiders(&world);
        assert_eq!(outside.load(Relaxed), 29);
        assert_eq!(raid.get_total_raiders_alive(), 1);
        world
            .portal_poi
            .lock()
            .map_err(|e| e.to_string())?
            .release(&home);
        raid.update_living_raiders(&world);
        assert_eq!(raid.get_total_raiders_alive(), 0);
        assert!(!raid.group_to_leader_map.contains_key(&2));
        assert_eq!(mob.get_raider_data().raid_id.load(), None);
        assert_eq!(raid.total_health, 0.0);
        raid.join_raid(2, uuid, &member);
        assert_eq!(outside.load(Relaxed), 0);
        // Positions within the same block share the same distance in Raid.updateRaiders.
        living.entity.set_pos(Vector3::new(-111.5, 64.0, 0.0));
        raid.update_living_raiders(&world);
        assert_eq!(raid.get_total_raiders_alive(), 0);
        assert_eq!(raid.total_health, 0.0);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn chunk_reload_restores_raid_members_and_leader_without_adding_health()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = Vector3::new(37.0, 64.0, 5.0);
        let chunk_pos = Vector2::new(2, 0);
        let chunk = world.level.get_entity_chunk(chunk_pos).await;
        assert!(world.activate_entity_chunk(&chunk).is_some());
        let mut raid = Raid::new(1, BlockPos::floored_v(pos), Difficulty::Normal);
        let pillager =
            || PillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::PILLAGER));
        let captain = pillager();
        captain.set_patrol_leader(true);
        let leader_id = captain.get_entity().entity_uuid;
        raid.group_to_leader_map.insert(2, leader_id);
        for member in [captain, pillager()] {
            let uuid = member.get_entity().entity_uuid;
            let entity: Arc<dyn EntityBase> = member;
            world.spawn_entity(entity.clone());
            raid.join_raid(2, uuid, &entity);
        }
        let initial_health = raid.total_health;
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .raid_map
            .insert(1, raid);

        // Restore once after the raid prunes unloaded UUIDs and again while they remain registered.
        for prune in [true, false] {
            world.remove_entities_in_chunks([chunk_pos]).await;
            if prune {
                let mut raids = world.raids.lock().map_err(|e| e.to_string())?;
                let raid = raids.get_mut(1).ok_or("missing raid")?;
                raid.update_living_raiders(&world);
                assert_eq!(raid.get_total_raiders_alive(), 0);
                assert!(!raid.group_to_leader_map.contains_key(&2));
            }
            let loaded = world
                .activate_entity_chunk(&chunk)
                .ok_or("chunk stayed live")?;
            assert_eq!(loaded.len(), 2);
            for entity in loaded {
                let raider = entity
                    .get_mob()
                    .and_then(|mob| mob.as_raider())
                    .ok_or("expected raider")?;
                assert!(raider.has_active_raid());
                assert_eq!(raider.get_wave(), 2);
                assert_eq!(
                    raider.is_captain(),
                    entity.get_entity().entity_uuid == leader_id
                );
            }
            let raids = world.raids.lock().map_err(|e| e.to_string())?;
            let raid = raids.get(1).ok_or("missing raid")?;
            assert_eq!(raid.get_total_raiders_alive(), 2);
            assert_eq!(raid.total_health, initial_health);
            assert_eq!(raid.group_to_leader_map.get(&2), Some(&leader_id));
        }
        world.level.shutdown().await;
        Ok(())
    }
}
