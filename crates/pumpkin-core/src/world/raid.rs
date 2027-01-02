use std::collections::{HashMap, HashSet};
use std::sync::Arc;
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
use pumpkin_world::world_info::data_files::{RaidSaveEntry, RaidsData};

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

    #[must_use]
    pub fn from_serialized_name(name: &str) -> Option<Self> {
        match name {
            "ongoing" => Some(Self::Ongoing),
            "victory" => Some(Self::Victory),
            "loss" => Some(Self::Loss),
            "stopped" => Some(Self::Stopped),
            _ => None,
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

pub(crate) enum RaidAction {
    Pair {
        entity: Arc<dyn EntityBase>,
        tracked: Option<Arc<crate::world::entity_tracker::TrackedEntity>>,
    },
    ShowBar(Arc<Player>, Arc<Bossbar>),
    HideBar(Arc<Player>, Uuid),
    UpdateBar(Vec<Arc<Player>>, Box<Bossbar>),
    Horn(BlockPos),
    Mount {
        ravager: Arc<dyn EntityBase>,
        rider: Arc<dyn EntityBase>,
    },
    Victory {
        player: Arc<Player>,
        effect: Effect,
    },
}

impl RaidAction {
    pub(crate) fn apply(self, world: &World) {
        match self {
            Self::Pair { entity, tracked } => {
                if let Some(tracked) = tracked
                    && !world.entity_tracker.pair_registered(&tracked, world)
                {
                    return;
                }
                if !entity.get_entity().is_removed() {
                    world.add_pending_riders(&entity, &mut None);
                }
            }
            Self::ShowBar(player, bar) => player.send_bossbar(&bar),
            Self::HideBar(player, id) => player.remove_bossbar(id),
            Self::UpdateBar(players, bar) => {
                for player in players {
                    player.update_bossbar_health(&bar.uuid, bar.health);
                    player.update_bossbar_title(&bar.uuid, bar.title.clone());
                }
            }
            Self::Horn(pos) => Raid::play_horn(world, pos),
            Self::Mount { ravager, rider } => {
                if !ravager.get_entity().is_removed() && !rider.get_entity().is_removed() {
                    ravager.get_entity().add_passenger(ravager.clone(), rider);
                }
            }
            Self::Victory { player, effect } => {
                player.add_effect(effect);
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
    /// True after loading a started raid from disk until entity chunks in raid range are loaded.
    pub restoring_entities: bool,
}

pub(crate) const RAID_CHUNK_RADIUS: i32 = 7;

impl Raid {
    pub const VALID_RAID_RADIUS: f64 = 96.0;
    pub const VALID_RAID_RADIUS_SQR: f64 = 9216.0;
    pub const RAID_REMOVAL_THRESHOLD_SQR: f64 = 12544.0;
    pub const MAX_RAID_OMEN_LEVEL: i32 = 5;

    #[must_use]
    fn default_bossbar() -> Bossbar {
        let mut bossbar = Bossbar::new(TextComponent::translate("event.minecraft.raid", []));
        bossbar.color = BossbarColor::Red;
        bossbar.division = BossbarDivisions::Notches10;
        bossbar.health = 0.0;
        bossbar
    }

    #[must_use]
    pub fn new(id: i32, center: BlockPos, difficulty: Difficulty) -> Self {
        let bossbar = Self::default_bossbar();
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
            restoring_entities: false,
        }
    }

    #[must_use]
    pub fn from_save_entry(entry: RaidSaveEntry) -> Option<Self> {
        let status = RaidStatus::from_serialized_name(&entry.status)?;
        Some(Self {
            id: entry.id,
            center: BlockPos::new(entry.center[0], entry.center[1], entry.center[2]),
            status,
            active: entry.active,
            started: entry.started,
            ticks_active: u64::try_from(entry.ticks_active).unwrap_or(0),
            raid_omen_level: entry.raid_omen_level.clamp(0, Self::MAX_RAID_OMEN_LEVEL),
            groups_spawned: entry.groups_spawned.max(0),
            num_groups: entry.group_count.max(0),
            raid_cooldown_ticks: entry.cooldown_ticks.max(0),
            post_raid_ticks: entry.post_raid_ticks.max(0),
            celebration_ticks: 0,
            total_health: entry.total_health.max(0.0),
            bossbar: Self::default_bossbar(),
            group_to_leader_map: HashMap::new(),
            group_raider_map: HashMap::new(),
            heroes_of_the_village: entry.heroes_of_the_village.into_iter().collect(),
            players_in_raid: HashSet::new(),
            wave_spawn_pos: None,
            restoring_entities: entry.started
                && entry.groups_spawned > 0
                && entry.total_health > 0.0,
        })
    }

    #[must_use]
    pub fn to_save_entry(&self) -> RaidSaveEntry {
        RaidSaveEntry {
            id: self.id,
            started: self.started,
            active: self.active,
            ticks_active: i64::try_from(self.ticks_active).unwrap_or(i64::MAX),
            raid_omen_level: self.raid_omen_level,
            groups_spawned: self.groups_spawned,
            cooldown_ticks: self.raid_cooldown_ticks,
            post_raid_ticks: self.post_raid_ticks,
            total_health: self.total_health,
            group_count: self.num_groups,
            status: self.status.get_serialized_name().to_string(),
            center: [self.center.0.x, self.center.0.y, self.center.0.z],
            heroes_of_the_village: self.heroes_of_the_village.iter().copied().collect(),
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
    pub const fn get_enchant_odds(&self) -> f32 {
        match self.raid_omen_level {
            2 => 0.1,
            3 => 0.25,
            4 => 0.5,
            5 => 0.75,
            _ => 0.0,
        }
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
        self.stop_with_actions(world, &mut |action| action.apply(world));
    }

    fn stop_with_actions(&mut self, world: &World, emit: &mut dyn FnMut(RaidAction)) {
        self.active = false;
        self.status = RaidStatus::Stopped;
        self.clear_players(world, emit);
    }

    pub fn remove_all_players(&mut self, world: &World) {
        self.clear_players(world, &mut |action| action.apply(world));
    }

    fn clear_players(&mut self, world: &World, emit: &mut dyn FnMut(RaidAction)) {
        let players = world.players.load();
        for player in players.iter() {
            if self.players_in_raid.contains(&player.gameprofile.id) {
                emit(RaidAction::HideBar(player.clone(), self.bossbar.uuid));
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

    #[must_use]
    pub fn get_leader(&self, wave: i32) -> Option<Uuid> {
        self.group_to_leader_map.get(&wave).copied()
    }

    pub fn set_leader(&mut self, wave: i32, uuid: Uuid) {
        self.group_to_leader_map.insert(wave, uuid);
    }

    pub fn remove_leader(&mut self, wave: i32) {
        self.group_to_leader_map.remove(&wave);
    }

    pub fn remove_from_raid(
        &mut self,
        world: &World,
        uuid: Uuid,
        raider: &dyn crate::entity::mob::raider::Raider,
        remove_from_total_health: bool,
    ) {
        if self.detach_raider(uuid, raider, remove_from_total_health) {
            self.update_bossbar(world);
        }
    }

    pub(crate) fn detach_raider(
        &mut self,
        uuid: Uuid,
        raider: &dyn crate::entity::mob::raider::Raider,
        remove_from_total_health: bool,
    ) -> bool {
        let wave = raider.get_wave();
        raider.get_raider_data().raid_id.store(None);
        if let Some(raiders) = self.group_raider_map.get_mut(&wave)
            && raiders.remove(&uuid)
        {
            if remove_from_total_health {
                self.total_health = (self.total_health
                    - raider.get_mob_entity().living_entity.health.load())
                .max(0.0);
            }
            if self.group_to_leader_map.get(&wave) == Some(&uuid) {
                self.group_to_leader_map.remove(&wave);
            }
            return true;
        }
        false
    }

    pub fn join_existing_raider(
        &mut self,
        wave: i32,
        uuid: Uuid,
        raider: &dyn crate::entity::mob::raider::Raider,
    ) {
        if self.group_raider_map.entry(wave).or_default().insert(uuid) {
            raider.get_raider_data().raid_id.store(Some(self.id));
            raider.set_wave(wave);
            raider.set_can_join_raid(true);
            raider
                .get_raider_data()
                .ticks_outside_raid
                .store(0, std::sync::atomic::Ordering::Relaxed);
            self.total_health += raider.get_mob_entity().living_entity.health.load();
        }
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
        self.spawn_wave(world, pos, &mut |action| action.apply(world));
    }

    fn spawn_wave_member(
        &mut self,
        world: &World,
        wave: i32,
        entity: &Arc<dyn EntityBase>,
        emit: &mut dyn FnMut(RaidAction),
    ) {
        self.join_raid(wave, entity.get_entity().entity_uuid, entity);
        world.register_for_pairing(entity, None, |tracked| {
            emit(RaidAction::Pair {
                entity: entity.clone(),
                tracked,
            });
        });
    }

    fn spawn_wave(&mut self, world: &Arc<World>, pos: BlockPos, emit: &mut dyn FnMut(RaidAction)) {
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
                    raider.apply_raid_buffs(self, group_number, false);
                }

                self.spawn_wave_member(world, group_number, &entity_base, emit);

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
                            raider.apply_raid_buffs(self, group_number, false);
                        }
                        self.spawn_wave_member(world, group_number, &rider_base, emit);
                        emit(RaidAction::Mount {
                            ravager: entity_base,
                            rider: rider_base,
                        });
                    }
                }
            }
        }

        self.wave_spawn_pos = None;
        self.groups_spawned += 1;
        self.update_bossbar_with_actions(world, emit);
    }

    /// Vanilla `Raid.joinRaid` for a raider that is, or is about to be, in the world.
    pub fn join_raid(&mut self, wave: i32, uuid: Uuid, entity_base: &Arc<dyn EntityBase>) {
        self.group_raider_map.entry(wave).or_default().insert(uuid);

        if let Some(raider) = entity_base.get_mob().and_then(|mob| mob.as_raider()) {
            raider.get_raider_data().raid_id.store(Some(self.id));
            raider.set_wave(wave);
            raider.set_can_join_raid(true);
            raider
                .get_raider_data()
                .ticks_outside_raid
                .store(0, std::sync::atomic::Ordering::Relaxed);
        }

        if let Some(living) = entity_base.get_living_entity() {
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
        Self::play_horn(world, pos);
    }

    fn play_horn(world: &World, pos: BlockPos) {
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
        self.update_players_with_actions(world, &mut |action| action.apply(world));
    }

    fn update_players_with_actions(&mut self, world: &World, emit: &mut dyn FnMut(RaidAction)) {
        let mut bar = None;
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
                let bar = bar.get_or_insert_with(|| Arc::new(self.bossbar.clone()));
                emit(RaidAction::ShowBar(player.clone(), bar.clone()));
                self.players_in_raid.insert(id);
            } else if was_in && !is_in {
                emit(RaidAction::HideBar(player.clone(), self.bossbar.uuid));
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
                        let health = e
                            .get_living_entity()
                            .map_or(0.0, |living| living.health.load());
                        let is_dead = health <= 0.0;
                        let pos = e.get_entity().pos.load();
                        let dist_sq = pos.squared_distance_to_vec(&center_f64);
                        if is_dead || dist_sq >= Self::RAID_REMOVAL_THRESHOLD_SQR {
                            if !is_dead {
                                self.total_health = (self.total_health - health).max(0.0);
                            }
                            if let Some(raider) = e.get_mob().and_then(|mob| mob.as_raider()) {
                                raider.get_raider_data().raid_id.store(None);
                            }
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
        self.update_bossbar_with_actions(world, &mut |action| action.apply(world));
    }

    fn update_bossbar_with_actions(&mut self, world: &World, emit: &mut dyn FnMut(RaidAction)) {
        if let Some(update) = self.prepare_bossbar_update(world) {
            emit(update);
        }
    }

    // Release both raid locks before sending. Bedrock packet observers can save the world.
    pub(crate) fn prepare_bossbar_update(&mut self, world: &World) -> Option<RaidAction> {
        let living_health = self.get_health_of_living_raiders(world);
        let progress = if self.total_health > 0.0 {
            (living_health / self.total_health).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.bossbar.health = progress;

        let players: Vec<_> = world
            .players
            .load()
            .iter()
            .filter(|player| self.players_in_raid.contains(&player.gameprofile.id))
            .cloned()
            .collect();
        (!players.is_empty())
            .then(|| RaidAction::UpdateBar(players, Box::new(self.bossbar.clone())))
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

    fn are_raid_entity_chunks_loaded(&self, world: &Arc<World>) -> bool {
        const REQUIRED_CHUNK_RADIUS: i32 = 2;
        let is_entity_chunk_live = |pos: &pumpkin_util::math::vector2::Vector2<i32>| {
            world
                .level
                .get_entity_chunk_sync(pos)
                .is_some_and(|chunk| chunk.live.load(std::sync::atomic::Ordering::Acquire))
        };
        let center_chunk = self.center.chunk_position();
        if !world.level.is_chunk_loaded(&center_chunk) {
            return false;
        }
        if !is_entity_chunk_live(&center_chunk) {
            world.request_entity_chunk(center_chunk);
            return false;
        }
        if !self.restoring_entities {
            return true;
        }
        // Require the 5x5 chunks around the raid center to have both block and live entity
        // chunks loaded (and explicitly request/activate entity chunks for any loaded chunk
        // in raid range so low client view distance cannot stall restoration).
        let mut all_ready = true;
        for dx in -RAID_CHUNK_RADIUS..=RAID_CHUNK_RADIUS {
            for dz in -RAID_CHUNK_RADIUS..=RAID_CHUNK_RADIUS {
                let cp = pumpkin_util::math::vector2::Vector2::new(
                    center_chunk.x + dx,
                    center_chunk.y + dz,
                );
                let in_core =
                    dx.abs() <= REQUIRED_CHUNK_RADIUS && dz.abs() <= REQUIRED_CHUNK_RADIUS;
                let loaded = world.level.is_chunk_loaded(&cp);
                if in_core && !loaded {
                    all_ready = false;
                } else if loaded && !is_entity_chunk_live(&cp) {
                    world.request_entity_chunk(cp);
                    all_ready = false;
                }
            }
        }
        all_ready
    }

    pub fn tick(&mut self, world: &Arc<World>) {
        self.tick_with_actions(world, &mut |action| action.apply(world));
    }

    #[allow(clippy::too_many_lines)]
    fn tick_with_actions(&mut self, world: &Arc<World>, emit: &mut dyn FnMut(RaidAction)) {
        if self.is_stopped() {
            return;
        }

        if self.status == RaidStatus::Ongoing {
            let was_active = self.active;
            self.active = self.are_raid_entity_chunks_loaded(world);
            if world.level_info.load().difficulty == Difficulty::Peaceful {
                self.stop_with_actions(world, emit);
                return;
            }
            if was_active && !self.active {
                self.clear_players(world, emit);
                if self.started && self.groups_spawned > 0 && self.total_health > 0.0 {
                    self.restoring_entities = true;
                }
            }
            if !self.active {
                return;
            }
            if self.restoring_entities {
                self.restoring_entities = false;
            }

            self.ticks_active += 1;
            if self.ticks_active >= 48000 {
                self.stop_with_actions(world, emit);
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
                        self.update_players_with_actions(world, emit);
                    }

                    self.raid_cooldown_ticks -= 1;
                    self.bossbar.health =
                        ((300 - self.raid_cooldown_ticks) as f32 / 300.0).clamp(0.0, 1.0);
                }
            }

            if self.ticks_active.is_multiple_of(20) {
                self.update_players_with_actions(world, emit);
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
                self.update_bossbar_with_actions(world, emit);
            }

            while self.should_spawn_group() {
                let spawn_pos = self
                    .wave_spawn_pos
                    .or_else(|| self.find_random_spawn_pos(20))
                    .unwrap_or(self.center);

                self.started = true;
                self.spawn_wave(world, spawn_pos, emit);
                emit(RaidAction::Horn(spawn_pos));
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
                            emit(RaidAction::Victory {
                                player: player.clone(),
                                effect: effect.clone(),
                            });
                        }
                    }
                }
            }
        } else if self.is_over() {
            self.celebration_ticks += 1;
            if self.celebration_ticks >= 600 {
                self.stop_with_actions(world, emit);
                return;
            }

            if self.celebration_ticks.is_multiple_of(20) {
                self.update_players_with_actions(world, emit);
                if self.is_victory() {
                    self.bossbar.health = 0.0;
                    self.bossbar.title =
                        TextComponent::translate("event.minecraft.raid.victory.full", []);
                } else {
                    self.bossbar.title =
                        TextComponent::translate("event.minecraft.raid.defeat.full", []);
                }
                self.update_bossbar_with_actions(world, emit);
            }
        }
    }
}

#[derive(Default)]
pub struct Raids {
    pub raid_map: HashMap<i32, Raid>,
    pub next_id: i32,
    pub tick_counter: u64,
}

impl Raids {
    #[must_use]
    pub fn from_save_data(data: RaidsData) -> Self {
        let mut raid_map = HashMap::with_capacity(data.raids.len());
        let mut max_id = 0;
        for entry in data.raids {
            if let Some(raid) = Raid::from_save_entry(entry) {
                max_id = max_id.max(raid.id);
                raid_map.insert(raid.id, raid);
            }
        }
        Self {
            raid_map,
            next_id: data.next_id.max(max_id).max(1),
            tick_counter: u64::try_from(data.tick).unwrap_or(0),
        }
    }

    #[must_use]
    pub fn to_save_data(&self) -> RaidsData {
        let mut raids: Vec<RaidSaveEntry> =
            self.raid_map.values().map(Raid::to_save_entry).collect();
        raids.sort_unstable_by_key(|entry| entry.id);
        RaidsData {
            raids,
            next_id: self.next_id,
            tick: i32::try_from(self.tick_counter).unwrap_or(i32::MAX),
        }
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
        let pos_f64 = pos.to_f64();
        self.raid_map.values().find(|r| {
            r.is_active()
                && r.center.to_f64().squared_distance_to_vec(&pos_f64)
                    <= Raid::VALID_RAID_RADIUS_SQR
        })
    }

    pub fn get_raid_at_mut(&mut self, pos: &BlockPos) -> Option<&mut Raid> {
        let pos_f64 = pos.to_f64();
        self.raid_map.values_mut().find(|r| {
            r.is_active()
                && r.center.to_f64().squared_distance_to_vec(&pos_f64)
                    <= Raid::VALID_RAID_RADIUS_SQR
        })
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
            world.mark_raid_active();
            id
        });
        let raid = self.raid_map.get_mut(&id)?;
        let triggered = (!raid.is_started() || raid.raid_omen_level < Raid::MAX_RAID_OMEN_LEVEL)
            && raid.absorb_raid_omen(omen_amplifier);
        Some((id, triggered))
    }

    /// A raid already waiting on an unloaded village has no players or
    /// raiders to update. A newly inactive raid still needs its last update
    /// to remove the boss bar.
    pub(super) fn tick_if_idle(&mut self, world: &World) -> bool {
        if !self.raid_map.is_empty() {
            let info = world.level_info.load();
            if !info.game_rules.raids
                || info.difficulty == Difficulty::Peaceful
                || self.raid_map.values().any(|raid| {
                    raid.active
                        || raid.status != RaidStatus::Ongoing
                        || world.level.is_chunk_loaded(&raid.center.chunk_position())
                })
            {
                return false;
            }
        }
        self.tick_counter += 1;
        true
    }

    pub fn tick(&mut self, world: &Arc<World>) {
        self.tick_with_actions(world, &mut |action| action.apply(world));
    }

    pub(super) fn tick_with_actions(
        &mut self,
        world: &Arc<World>,
        emit: &mut dyn FnMut(RaidAction),
    ) {
        self.tick_counter += 1;

        let raids_enabled = world.level_info.load().game_rules.raids;
        let mut stopped_ids = Vec::new();
        for (&id, raid) in &mut self.raid_map {
            if !raids_enabled {
                raid.stop_with_actions(world, emit);
            }
            // Like vanilla, a raid that stops during its tick is removed on the next one.
            if raid.is_stopped() {
                stopped_ids.push(id);
            } else {
                raid.tick_with_actions(world, emit);
            }
        }

        for id in stopped_ids {
            if let Some(mut raid) = self.raid_map.remove(&id) {
                raid.clear_players(world, emit);
            }
        }
    }
}
