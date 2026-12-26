pub mod ender_dragon;
pub mod wither;

enum BossBehavior {
    EnderDragon,
    Wither,
}

impl super::EntityBehavior for BossBehavior {
    fn sanitize_scale(&self, scale: f32) -> f32 {
        match self {
            Self::EnderDragon => 1.0,
            Self::Wither => scale,
        }
    }

    fn accepts_effects(&self) -> bool {
        false
    }

    fn can_ride(&self) -> bool {
        false
    }
}
