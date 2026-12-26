use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct TransferPlayerUIOptions {
    title_text: Option<String>,
    body_text: Option<String>,
    title_visible: Option<bool>,
    body_visible: Option<bool>,
    cancel_button_text: Option<String>,
    cancel_button_visible: Option<bool>,
    cancel_button_delay_seconds: Option<f32>,
}
