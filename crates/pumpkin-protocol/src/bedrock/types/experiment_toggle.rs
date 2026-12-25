use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct ExperimentToggle {
    pub name: String,
    pub enabled: bool,
}
