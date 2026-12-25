/// Client control interaction model style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum InteractionModel {
    /// Touch drag and tap interaction.
    Touch = 0,
    /// Centered crosshair interaction.
    Crosshair = 1,
    /// Classic D-pad and tap controls.
    Classic = 2,
}
