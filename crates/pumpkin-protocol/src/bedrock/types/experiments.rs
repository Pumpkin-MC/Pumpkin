use crate::{bedrock::types::ExperimentToggle, serial::PacketWrite};

#[derive(Default, PacketWrite)]
pub struct Experiments {
    #[serial(u32_prefix)]
    pub toggles: Vec<ExperimentToggle>,
    pub experiments_ever_toggled: bool,
}
