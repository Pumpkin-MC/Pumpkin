use pumpkin_macros::Event;

/// Fires when the server finishes its tick. With independent region ticks,
/// a late region can still be processing that tick when a listener runs.
#[derive(Event, Clone)]
pub struct ServerTickEndEvent {
    /// Zero-based server tick number.
    pub tick: i32,

    /// Time spent on the server tick in nanoseconds, excluding any work that continues afterward.
    pub duration_nanos: i64,
}

impl ServerTickEndEvent {
    /// Creates a new `ServerTickEndEvent`.
    #[must_use]
    pub const fn new(tick: i32, duration_nanos: i64) -> Self {
        Self {
            tick,
            duration_nanos,
        }
    }
}
