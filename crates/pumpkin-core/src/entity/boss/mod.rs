pub mod ender_dragon;
pub mod wither;

struct BossBehavior;

impl super::EntityBehavior for BossBehavior {
    fn accepts_effects(&self) -> bool {
        false
    }

    fn can_ride(&self) -> bool {
        false
    }
}
