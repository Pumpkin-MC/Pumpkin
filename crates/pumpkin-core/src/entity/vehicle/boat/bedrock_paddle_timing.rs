const FULL_STRENGTH_INTERVAL: u64 = 10;
const RECENT_PADDLE_REDUCTION: f32 = 0.1;

/// Analog paddle timing in the Bedrock vehicle input step.
#[derive(Clone, Copy, Default)]
pub(super) struct BedrockPaddleTiming {
    tick: u64,
    last_full_strength: [Option<u64>; 2],
}

impl BedrockPaddleTiming {
    pub(super) fn tick(&mut self, analog_strengths: Option<[f32; 2]>) -> Option<[f32; 2]> {
        let tick = self.tick;
        self.tick = tick.wrapping_add(1);
        analog_strengths.map(|strengths| {
            std::array::from_fn(|paddle| {
                let strength = strengths[paddle];
                if strength == 0.0 {
                    return strength;
                }
                let last = &mut self.last_full_strength[paddle];
                if last.is_some_and(|last| tick.wrapping_sub(last) < FULL_STRENGTH_INTERVAL) {
                    return (strength.abs() - RECENT_PADDLE_REDUCTION)
                        .max(0.0)
                        .copysign(strength);
                }
                *last = Some(tick);
                strength
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::BedrockPaddleTiming;

    #[test]
    fn paddles_keep_separate_windows_and_release_preserves_the_clock() {
        let mut timing = BedrockPaddleTiming::default();
        assert_eq!(timing.tick(Some([3.0, 0.0])), Some([3.0, 0.0]));
        assert_eq!(timing.tick(Some([3.0, 3.0])), Some([2.9, 3.0]));
        assert_eq!(timing.tick(Some([0.0, 0.0])), Some([0.0, 0.0]));
        assert_eq!(timing.tick(Some([-3.0, -0.07])), Some([-2.9, -0.0]));
        for _ in 4..10 {
            assert_eq!(timing.tick(None), None);
        }
        assert_eq!(timing.tick(Some([3.0, 3.0])), Some([3.0, 2.9]));
        assert_eq!(timing.tick(Some([3.0, 3.0])), Some([2.9, 3.0]));
    }
}
