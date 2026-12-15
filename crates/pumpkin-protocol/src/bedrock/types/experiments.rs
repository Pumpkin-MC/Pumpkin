use std::io::{Error, Write};

use crate::{bedrock::types::ExperimentToggle, serial::PacketWrite};

#[derive(Default)]
pub struct Experiments {
    pub toggles: Vec<ExperimentToggle>,
    pub experiments_ever_toggled: bool,
}

impl PacketWrite for Experiments {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        (self.toggles.len() as u32).write(writer)?;
        for toggle in &self.toggles {
            toggle.write(writer)?;
        }
        self.experiments_ever_toggled.write(writer)?;

        Ok(())
    }
}
