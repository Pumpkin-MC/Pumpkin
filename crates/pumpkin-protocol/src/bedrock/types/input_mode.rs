/// Primary physical input peripheral used by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum InputMode {
    /// Standard desktop mouse and keyboard.
    Mouse = 1,
    /// Mobile touchscreen controls.
    Touch = 2,
    /// Console gamepad or controller.
    GamePad = 3,
    /// Motion controller (VR / AR).
    MotionController = 4,
}
