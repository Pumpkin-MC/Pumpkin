use super::{EnderDragonEntity, Phase};
use crate::entity::EntityBase;

impl Phase {
    pub(super) fn hover(&self, dragon: &EnderDragonEntity) {
        self.flight()
            .target
            .get_or_insert_with(|| dragon.get_entity().pos.load());
    }
}
