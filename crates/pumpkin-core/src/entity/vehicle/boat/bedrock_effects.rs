use pumpkin_protocol::bedrock::client::CLevelSoundEvent;
use pumpkin_protocol::codec::var_int::VarInt;

use super::AbstractBoat;
use crate::entity::{EntityBase, entity_type_to_bedrock_identifier};

const SPLASH_VOLUME_SCALE: f32 = 16_777_215.0;

impl AbstractBoat {
    pub(super) fn splash_into_water(&self, caller: &dyn EntityBase) {
        let hull = self.get_entity();
        let world = hull.world.load_full();
        let position = hull.pos.load();
        let epoch = hull.vehicle_motion_epoch();
        let bounds = hull.bounding_box.load();
        let sound_position = (bounds.min + bounds.max) * 0.5;
        let velocity = hull.velocity.load().to_f32_lossy();
        let volume_multiplier = if self.get_controlling_passenger().is_some() {
            0.9
        } else {
            0.2
        };
        let weighted_speed_squared =
            velocity.x * velocity.x * 0.2 + velocity.y * velocity.y + velocity.z * velocity.z * 0.2;
        let volume = (weighted_speed_squared.sqrt() * volume_multiplier).min(1.0);

        hull.water_splash_effect(caller);
        if hull.is_silent() || !hull.water_contact_is_current(&world, position, epoch) {
            return;
        }

        world.broadcast_bedrock_level_sound_if(
            &sound_position,
            &CLevelSoundEvent {
                sound_event: "splash".to_owned(),
                position: sound_position.to_f32_lossy(),
                data: VarInt((volume * SPLASH_VOLUME_SCALE) as i32),
                actor_identifier: entity_type_to_bedrock_identifier(hull.entity_type).to_owned(),
                is_baby: false,
                is_global: false,
                actor_unique_id: i64::from(hull.entity_id),
                fire_at_position: None,
            },
            || !hull.is_silent() && hull.water_contact_is_current(&world, position, epoch),
        );
    }
}
