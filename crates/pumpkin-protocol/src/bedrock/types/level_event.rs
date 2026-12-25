/// Identifiers for common level-wide events and particle effects.
#[repr(i32)]
pub enum LevelEvent {
    // There are hundreds of these, adding only what we need for now
    /// Plays amethyst resonance with the pitch in thousandths.
    SoundAmethystResonate = 1067,
    /// Emits block break particles at the target position.
    ParticlesDestroyBlock = 2001,
    /// Bedrock particle events combine the legacy particle mask and particle type.
    ParticlesCreakingCrumble = 0x4000 | 0x5e,
    /// Initiates a block cracking animation.
    BlockStartBreak = 3600,
    /// Cancels or completes a block cracking animation.
    BlockStopBreak = 3601,
    /// Advances the crack stage of a block cracking animation.
    BlockUpdateBreak = 3602,
}
