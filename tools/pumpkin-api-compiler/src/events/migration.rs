//! Additive record migrations. Renames and type changes need explicit adapters.
use super::{ResolvedEvent, WireField};
use std::collections::BTreeSet;
use wit_encoder::Record;

impl<'core> ResolvedEvent<'core> {
    /// Plan assignments into an existing event for an older, additive contract.
    /// Even a replacement handler cannot overwrite fields absent from its WIT.
    /// This compares field names and immediate wire types. The caller must first
    /// verify semantic identity, nested type definitions and resource ownership.
    /// The caller supplies the old contract's write permissions and must enforce
    /// handler access before executing the generated assignments.
    pub fn additive_writeback(
        &self,
        previous: &Record,
        writable: &BTreeSet<&str>,
    ) -> Result<Vec<&WireField<'core>>, String> {
        let mut assignments = Vec::new();
        for field in previous.fields() {
            let name = field.name().raw_name();
            let Some(current) = self
                .fields
                .iter()
                .find(|f| f.name == name && &f.ty == field.type_())
            else {
                return Err(format!(
                    "{}.{} requires a migration adapter",
                    self.record, name
                ));
            };
            if current.writable && writable.contains(name) {
                assignments.push(current);
            }
        }
        Ok(assignments)
    }
}
