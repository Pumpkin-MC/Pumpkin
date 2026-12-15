use super::World;
use pumpkin_data::{
    BlockDirection,
    game_event::GameEvent,
    tag::{self, Taggable},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use uuid::Uuid;

pub const PARTICLE_SEND_DISTANCE: f64 = 32.0;

#[derive(Clone)]
pub struct VibrationInfo {
    pub(crate) event: GameEvent,
    pub(crate) distance: f32,
    pub(crate) pos: Vector3<f64>,
    pub(crate) source: Option<Uuid>,
    pub(crate) projectile_owner: Option<Uuid>,
}

impl VibrationInfo {
    fn read_nbt(nbt: &NbtCompound) -> Option<Self> {
        let event = GameEvent::from_name(nbt.get_string("game_event")?)?;
        let distance = nbt.get_float("distance")?;
        let pos = nbt.get_list("pos")?;
        if pos.len() != 3 || !distance.is_finite() || distance < 0.0 {
            return None;
        }
        let pos = Vector3::new(
            pos[0].extract_double()?,
            pos[1].extract_double()?,
            pos[2].extract_double()?,
        );
        if !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite() {
            return None;
        }
        Some(Self {
            event,
            distance,
            pos,
            source: nbt.get_uuid("source"),
            projectile_owner: nbt.get_uuid("projectile_owner"),
        })
    }

    fn write_nbt(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_string("game_event", format!("minecraft:{}", self.event.name()));
        nbt.put_float("distance", self.distance);
        nbt.put_list(
            "pos",
            vec![
                NbtTag::Double(self.pos.x),
                NbtTag::Double(self.pos.y),
                NbtTag::Double(self.pos.z),
            ],
        );
        if let Some(source) = self.source {
            nbt.put_uuid("source", source);
        }
        if let Some(owner) = self.projectile_owner {
            nbt.put_uuid("projectile_owner", owner);
        }
        nbt
    }
}

#[derive(Default)]
pub struct VibrationData {
    pub(crate) current: Option<VibrationInfo>,
    pub(crate) candidate: Option<(VibrationInfo, i64)>,
    pub(crate) delay: i32,
    pub(crate) reload_particle: bool,
}

impl VibrationData {
    pub(crate) fn tick(
        &mut self,
        time: i64,
        destination: Vector3<f64>,
        can_receive: impl FnOnce() -> bool,
        mut send_particle: impl FnMut(Vector3<f64>, i32) -> bool,
    ) -> bool {
        if self.current.is_none()
            && self
                .candidate
                .as_ref()
                .is_some_and(|(_, tick)| *tick < time)
            && let Some((event, _)) = self.candidate.take()
        {
            self.delay = event.distance.floor() as i32;
            send_particle(event.pos, self.delay);
            self.current = Some(event);
        }
        let Some(event) = &self.current else {
            self.reload_particle = false;
            return false;
        };
        if self.reload_particle && self.delay > 0 {
            let initial = (event.distance.floor() as i32).max(1);
            let alpha = 1.0 - f64::from(self.delay) / f64::from(initial);
            if send_particle(event.pos.lerp(&destination, alpha), self.delay) {
                self.reload_particle = false;
            }
        }
        self.delay = (self.delay - 1).max(0);
        self.delay == 0 && can_receive()
    }

    pub(crate) fn read_nbt(nbt: &NbtCompound) -> Self {
        let Some(selector) = nbt.get_compound("selector") else {
            return Self::default();
        };
        let Some(tick) = selector.get_long("tick") else {
            return Self::default();
        };
        let delay = nbt.get_int("event_delay").unwrap_or(0);
        if delay < 0 {
            return Self::default();
        }
        Self {
            current: nbt.get_compound("event").and_then(VibrationInfo::read_nbt),
            candidate: selector
                .get_compound("event")
                .and_then(VibrationInfo::read_nbt)
                .map(|event| (event, tick)),
            delay,
            reload_particle: true,
        }
    }

    pub(crate) fn write_nbt(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        if let Some(event) = &self.current {
            nbt.put_compound("event", event.write_nbt());
        }
        let mut selector = NbtCompound::new();
        selector.put_long(
            "tick",
            self.candidate.as_ref().map_or(-1, |(_, tick)| *tick),
        );
        if let Some((event, _)) = &self.candidate {
            selector.put_compound("event", event.write_nbt());
        }
        nbt.put_compound("selector", selector);
        nbt.put_int("event_delay", self.delay);
        nbt
    }
}

pub fn is_occluded(world: &World, origin: Vector3<f64>, destination: Vector3<f64>) -> bool {
    let from = BlockPos::floored_v(origin).to_centered_f64();
    let to = BlockPos::floored_v(destination).to_centered_f64();
    BlockDirection::all().iter().all(|direction| {
        let nudged_source = from + direction.to_offset().to_f64() * f64::from(1.0e-5f32);
        pumpkin_world::clip::traverse_blocks(nudged_source, to, |pos| {
            world
                .get_block(pos)
                .has_tag(&tag::Block::MINECRAFT_OCCLUDES_VIBRATION_SIGNALS)
                .then_some(())
        })
        .is_some()
    })
}

pub fn valid_source(event: GameEvent, context: &super::game_event::GameEventContext<'_>) -> bool {
    let Some(source) = context.source_entity else {
        return true;
    };
    let ignored_while_sneaking = tag::GameEvent::MINECRAFT_IGNORE_VIBRATIONS_SNEAKING
        .0
        .contains(&event.name());
    !source.is_spectator()
        && (!source.is_stepping_carefully() || !ignored_while_sneaking)
        && !source.dampens_vibrations()
}
