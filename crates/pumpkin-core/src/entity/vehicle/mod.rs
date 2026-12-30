mod block_effects;
pub mod boat;
pub mod minecart;
pub(crate) mod movement_history;
#[allow(clippy::module_inception)]
pub mod vehicle;

pub(crate) const DEFAULT_GRAVITY: f64 = 0.04;
