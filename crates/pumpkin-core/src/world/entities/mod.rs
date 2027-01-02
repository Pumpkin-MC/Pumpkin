mod entity_index;
pub(crate) use entity_index::EntityIndex;
pub(super) use entity_index::{CELL_SIZE, PlayerRegistry};
pub mod entity_islands;
pub mod entity_tracker;
mod items;
mod query;
mod registration;
#[cfg(test)]
mod registration_tests;
mod registry;
pub use registry::EntityRegistry;
