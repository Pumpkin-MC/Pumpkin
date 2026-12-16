use crate::entity::player::Player;
use crate::net::ClientPlatform;
use bitflags::bitflags;
use pumpkin_protocol::bedrock::{
    packets::client::boss_event::CBossEvent as BBossEvent,
    types::{ActorUniqueID, BossBarColor as BBossBarColor, BossBarOverlay as BBossBarOverlay},
};
use pumpkin_protocol::java::client::play::{BosseventAction, CBossEvent};
use pumpkin_util::text::TextComponent;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BossbarColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    White,
}

impl BossbarColor {
    #[must_use]
    pub const fn to_bedrock(self) -> BBossBarColor {
        match self {
            Self::Pink => BBossBarColor::Pink,
            Self::Blue => BBossBarColor::Blue,
            Self::Red => BBossBarColor::Red,
            Self::Green => BBossBarColor::Green,
            Self::Yellow => BBossBarColor::Yellow,
            Self::Purple => BBossBarColor::Purple,
            Self::White => BBossBarColor::White,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BossbarDivisions {
    NoDivision,
    Notches6,
    Notches10,
    Notches12,
    Notches20,
}

impl BossbarDivisions {
    #[must_use]
    pub const fn to_bedrock(self) -> BBossBarOverlay {
        match self {
            Self::NoDivision => BBossBarOverlay::Progress,
            Self::Notches6 => BBossBarOverlay::Notched6,
            Self::Notches10 => BBossBarOverlay::Notched10,
            Self::Notches12 => BBossBarOverlay::Notched12,
            Self::Notches20 => BBossBarOverlay::Notched20,
        }
    }
}

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct BossbarFlags: u8 {
        const DARKEN_SKY = 0x01;
        const DRAGON_BAR = 0x02;
        const CREATE_FOG = 0x04;
    }
}

#[derive(Clone)]
pub struct Bossbar {
    pub uuid: Uuid,
    pub title: TextComponent,
    pub health: f32,
    pub color: BossbarColor,
    pub division: BossbarDivisions,
    pub flags: BossbarFlags,
}

impl Bossbar {
    #[must_use]
    pub fn new(title: TextComponent) -> Self {
        let uuid = Uuid::new_v4();

        Self {
            uuid,
            title,
            health: 0.0,
            color: BossbarColor::White,
            division: BossbarDivisions::NoDivision,
            flags: BossbarFlags::empty(),
        }
    }
}

#[inline]
#[must_use]
pub const fn bossbar_bedrock_id(uuid: &Uuid) -> ActorUniqueID {
    let (high, low) = uuid.as_u64_pair();
    let id = (high ^ low) & 0x7FFF_FFFF_FFFF_FFFF;
    ActorUniqueID(id as i64)
}

/// Extra methods for [`Player`] to send and manage the bossbar.
impl Player {
    pub fn send_bossbar(&self, bossbar: &Bossbar) {
        let boss_action = BosseventAction::Add {
            title: bossbar.title.clone(),
            health: bossbar.health,
            color: (bossbar.color as u8).into(),
            division: (bossbar.division as u8).into(),
            flags: bossbar.flags.bits(),
        };

        let je_packet = CBossEvent::new(&bossbar.uuid, boss_action);
        let boss_id = bossbar_bedrock_id(&bossbar.uuid);
        let be_packet = BBossEvent::show(
            boss_id,
            bossbar.title.clone().get_text(),
            bossbar.health,
            bossbar.color.to_bedrock(),
            bossbar.division.to_bedrock(),
        );

        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
        if let ClientPlatform::Bedrock(bedrock) = self.client.as_ref() {
            let register_packet = BBossEvent::register_player(boss_id);
            if let Ok(data) = bedrock.serialize_packet(&register_packet) {
                bedrock.try_enqueue_packet(data);
            }
        }
    }

    pub fn remove_bossbar(&self, uuid: Uuid) {
        let boss_action = BosseventAction::Remove;
        let je_packet = CBossEvent::new(&uuid, boss_action);
        let boss_id = bossbar_bedrock_id(&uuid);
        let unregister_packet = BBossEvent::unregister_player(boss_id);
        let be_packet = BBossEvent::hide(boss_id);

        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
        if let ClientPlatform::Bedrock(bedrock) = self.client.as_ref()
            && let Ok(data) = bedrock.serialize_packet(&unregister_packet)
        {
            bedrock.try_enqueue_packet(data);
        }
    }

    pub fn update_bossbar_health(&self, uuid: &Uuid, health: f32) {
        let boss_action = BosseventAction::UpdateHealth(health);
        let je_packet = CBossEvent::new(uuid, boss_action);
        let boss_id = bossbar_bedrock_id(uuid);
        let be_packet = BBossEvent::update_health(boss_id, health);
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }

    pub fn update_bossbar_title(&self, uuid: &Uuid, title: TextComponent) {
        let text = title.clone().get_text();
        let boss_action = BosseventAction::UpdateTile(title);
        let je_packet = CBossEvent::new(uuid, boss_action);
        let boss_id = bossbar_bedrock_id(uuid);
        let be_packet = BBossEvent::update_title(boss_id, text);
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }

    pub fn update_bossbar_style(
        &self,
        uuid: &Uuid,
        color: BossbarColor,
        dividers: BossbarDivisions,
    ) {
        let boss_action = BosseventAction::UpdateStyle {
            color: (color as u8).into(),
            dividers: (dividers as u8).into(),
        };

        let je_packet = CBossEvent::new(uuid, boss_action);
        let boss_id = bossbar_bedrock_id(uuid);
        let be_packet =
            BBossEvent::update_properties(boss_id, color.to_bedrock(), dividers.to_bedrock());
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }

    pub fn update_bossbar_flags(&self, uuid: &Uuid, flags: BossbarFlags) {
        let boss_action = BosseventAction::UpdateFlags(flags.bits());
        let je_packet = CBossEvent::new(uuid, boss_action);
        let boss_id = bossbar_bedrock_id(uuid);
        let be_packet =
            BBossEvent::update_properties(boss_id, BBossBarColor::Pink, BBossBarOverlay::Progress);
        self.try_enqueue_packet_editioned(&je_packet, &be_packet);
    }
}
