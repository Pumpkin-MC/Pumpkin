// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::PacketRead;

/// Sent by the client when selecting a recipe in the stonecutter container.
#[derive(Debug, PartialEq, Eq, PacketRead)]
#[packet(354)]
pub struct SStonecutterSetRecipe {
    /// Container ID of the stonecutter.
    pub container_id: u8,
    /// Selected recipe index.
    #[serial(varint)]
    pub recipe_index: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_stonecutter_set_recipe() {
        let mut reader = [12, 10].as_slice();
        let packet = SStonecutterSetRecipe::read(&mut reader).expect("read stonecutter set recipe");
        assert_eq!(packet.container_id, 12);
        assert_eq!(packet.recipe_index, 5);
    }
}
