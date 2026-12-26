use pumpkin_data::item_stack::ItemStack;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CrackinessLevel {
    None,
    Low,
    Medium,
    High,
}

pub struct Crackiness {
    low: f32,
    medium: f32,
    high: f32,
}

impl Crackiness {
    pub const GOLEM: Self = Self::new(0.75, 0.5, 0.25);

    pub const WOLF_ARMOR: Self = Self::new(0.95, 0.69, 0.32);

    #[must_use]
    pub fn by_damage(&self, stack: &ItemStack) -> CrackinessLevel {
        let Some(max) = stack.get_max_damage().filter(|max| *max > 0) else {
            return CrackinessLevel::None;
        };
        if stack.is_unbreakable() || stack.is_empty() {
            return CrackinessLevel::None;
        }
        self.by_fraction((max - stack.get_damage().clamp(0, max)) as f32 / max as f32)
    }

    const fn new(low: f32, medium: f32, high: f32) -> Self {
        Self { low, medium, high }
    }

    #[must_use]
    pub fn by_fraction(&self, fraction: f32) -> CrackinessLevel {
        if fraction < self.high {
            CrackinessLevel::High
        } else if fraction < self.medium {
            CrackinessLevel::Medium
        } else if fraction < self.low {
            CrackinessLevel::Low
        } else {
            CrackinessLevel::None
        }
    }
}
