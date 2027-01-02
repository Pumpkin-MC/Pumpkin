//! The server tick loop sets the pace of the game.
//!
//! At 20 ticks per second, a tick that takes 35 milliseconds leaves roughly
//! 15 milliseconds before the next one is due. Sleeping for a fixed interval
//! after each tick would make the game run more slowly as the server got
//! busier. Instead, the loop measures each deadline from the start of the
//! schedule and waits only for the time left over.
//!
//! # Falling behind
//!
//! When a tick finishes late, the next tick can start immediately. A longer
//! stall can leave the server several seconds behind. `apply_overload_skip`
//! moves the deadline forward by whole tick intervals to limit how much work
//! the server tries to catch up on.
//!
//! Each world receives both the scheduled and actual start of a normal tick.
//! This lets a region that was busy resume at the configured tick rate even
//! when the server is running several ticks back to back. A tick sprint runs
//! without these deadlines.

use crate::{
    plugin::server::{
        server_tick_end::ServerTickEndEvent, server_tick_start::ServerTickStartEvent,
    },
    server::Server,
};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tracing::{debug, warn};

const NANOSECONDS_PER_MILLISECOND: i64 = 1_000_000;
const NANOSECONDS_PER_SECOND: i64 = 1_000_000_000;
/// Vanilla `OVERLOADED_THRESHOLD_NANOS` (`20 * 1s / 20` = 1s).
const OVERLOADED_THRESHOLD_NANOS: i64 = 20 * NANOSECONDS_PER_SECOND / 20;
/// Vanilla `OVERLOADED_TICKS_THRESHOLD`.
const OVERLOADED_TICKS_THRESHOLD: i64 = 20;
/// Vanilla `OVERLOADED_WARNING_INTERVAL_NANOS`.
const OVERLOADED_WARNING_INTERVAL_NANOS: i64 = 10 * NANOSECONDS_PER_SECOND;
/// Vanilla `OVERLOADED_TICKS_WARNING_INTERVAL`.
const OVERLOADED_TICKS_WARNING_INTERVAL: i64 = 100;
/// Vanilla's absolute clock starts far past `lastOverloadWarningNanos = 0`,
/// so the first overload always passes the warning-interval check.
const NEVER_WARNED: i64 = i64::MIN / 2;

/// The next server tick deadline and the last time the schedule skipped ahead.
///
/// Both values use nanoseconds relative to the same monotonic clock. The
/// overload check uses the scheduled time of the last warning so that a
/// long tick cannot immediately trigger another skip.
#[derive(Clone, Copy)]
struct TickSchedule {
    next_tick_nanos: i64,
    last_overload_warning_nanos: i64,
}

impl TickSchedule {
    const fn new() -> Self {
        Self {
            next_tick_nanos: 0,
            last_overload_warning_nanos: NEVER_WARNED,
        }
    }
}

/// Runs the server's tick loop on the calling thread.
///
/// Call [`Ticker::run`] from a dedicated thread once the server is ready.
/// The thread waits between ticks while the runtime continues processing
/// connections and background tasks.
pub struct Ticker;

impl Ticker {
    pub(crate) fn spawn(server: Arc<Server>) -> std::io::Result<()> {
        // Register before spawning so shutdown cannot miss the last tick.
        let token = server.tick_tasks.token();
        std::thread::Builder::new()
            .name("Server-Ticker".into())
            .spawn(move || {
                let _token = token;
                Self::run_ticks(&server);
            })?;
        Ok(())
    }

    /// Ticks the server until it stops or a tick fails.
    ///
    /// The end-of-tick event reports the time spent in this iteration. A
    /// regional callback that missed its deadline may still be running when
    /// the event fires.
    pub fn run(server: &Arc<Server>) {
        let _token = server.tick_tasks.token();
        Self::run_ticks(server);
    }

    fn run_ticks(server: &Arc<Server>) {
        if server.stop_token.is_cancelled() {
            return;
        }
        // Single monotonic base, the schedule is plain nanosecond arithmetic.
        let base = Instant::now();
        let mut schedule = TickSchedule::new();
        server.game_test_driver.set_ticker_running(true);

        let park_thread = std::thread::current();
        let stop = server.stop_token.clone();
        server.runtime.spawn(async move {
            stop.cancelled().await;
            park_thread.unpark();
        });

        'ticker: loop {
            // Doubles as the tick-duration start, so the loop reads the clock twice.
            let tick_start_nanos = elapsed_nanos(base);
            let manager = &server.tick_rate_manager;
            let sprinting = manager.is_sprinting();
            let this_tick_nanos = if sprinting {
                0
            } else {
                manager.nanoseconds_per_tick()
            };

            // Vanilla `MinecraftServer.runServer`: skip ticks when more than
            // `OVERLOADED_THRESHOLD + 20 * nanosecondsPerTick` behind (~2s at 20 TPS).
            let (updated, skipped) =
                apply_overload_skip(schedule, tick_start_nanos, this_tick_nanos);
            schedule = updated;
            if let Some((behind_ms, ticks)) = skipped {
                warn!(
                    "Can't keep up! Is the server overloaded? Running {behind_ms}ms or {ticks} ticks behind"
                );
            }

            // Keep this tick's scheduled start for the region clocks before advancing the deadline.
            let scheduled = base + std::time::Duration::from_nanos(schedule.next_tick_nanos as u64);
            schedule.next_tick_nanos += this_tick_nanos;

            manager.tick();

            let tick_number = server.tick_count.load(Ordering::Relaxed);
            if server.plugin_manager.has_handlers::<ServerTickStartEvent>() {
                server
                    .plugin_manager
                    .fire_blocking(server, ServerTickStartEvent::new(tick_number));
            }

            let should_tick_game_tests = server.game_test_driver.has_work(server);

            if sprinting {
                manager.start_sprint_tick_work();
                if let Err(error) = server.runtime.block_on(server.tick()) {
                    warn!("Server tick failed: {error}");
                    server.stop_token.cancel();
                    break 'ticker;
                }

                if manager.end_sprint_tick_work() {
                    manager.finish_tick_sprint(server);
                }
            } else if let Err(error) = server.runtime.block_on(server.tick_at(Some(
                pumpkin_world::region::RegionTickTime {
                    scheduled,
                    now: base + std::time::Duration::from_nanos(tick_start_nanos as u64),
                    interval: std::time::Duration::from_nanos(this_tick_nanos as u64),
                },
            ))) {
                warn!("Server tick failed: {error}");
                server.stop_token.cancel();
                break 'ticker;
            }

            if should_tick_game_tests {
                server
                    .runtime
                    .block_on(server.game_test_driver.tick(server));
            }

            let tick_duration_nanos = elapsed_nanos(base) - tick_start_nanos;

            let tick_number = server.tick_count.load(Ordering::Relaxed);
            if server.plugin_manager.has_handlers::<ServerTickEndEvent>() {
                server.plugin_manager.fire_blocking(
                    server,
                    ServerTickEndEvent::new(tick_number, tick_duration_nanos),
                );
            }

            server.update_tick_times(tick_duration_nanos);

            if server.stop_token.is_cancelled() {
                break 'ticker;
            }

            wait_until_next_tick(server, base, schedule.next_tick_nanos);

            if server.stop_token.is_cancelled() {
                break 'ticker;
            }
        }

        server.game_test_driver.set_ticker_running(false);
        debug!("Ticker stopped");
    }
}

/// Vanilla `MinecraftServer.runServer` overload skip. Returns the updated schedule and,
/// when the deadline jumped, the `(behind_ms, ticks)` log payload.
///
/// Skip and warning share one gate, as in vanilla: at most one skip per
/// 10s + 100 ticks of deadline. In between, deadline stays behind and missed
/// ticks run back to back. Accepted lag for vanilla timing parity.
const fn apply_overload_skip(
    schedule: TickSchedule,
    now_nanos: i64,
    this_tick_nanos: i64,
) -> (TickSchedule, Option<(i64, i64)>) {
    let TickSchedule {
        next_tick_nanos,
        last_overload_warning_nanos,
    } = schedule;

    // Sprint tick: reset the deadline and the warning clock.
    if this_tick_nanos <= 0 {
        let reset = TickSchedule {
            next_tick_nanos: now_nanos,
            last_overload_warning_nanos: now_nanos,
        };
        return (reset, None);
    }

    let behind_nanos = now_nanos - next_tick_nanos;
    // Vanilla measures from the scheduled tick, not from now.
    let since_warning = next_tick_nanos - last_overload_warning_nanos;

    if behind_nanos > OVERLOADED_THRESHOLD_NANOS + OVERLOADED_TICKS_THRESHOLD * this_tick_nanos
        && since_warning
            >= OVERLOADED_WARNING_INTERVAL_NANOS
                + OVERLOADED_TICKS_WARNING_INTERVAL * this_tick_nanos
    {
        let ticks = behind_nanos / this_tick_nanos;
        let jumped = next_tick_nanos + ticks * this_tick_nanos;
        let behind_ms = behind_nanos / NANOSECONDS_PER_MILLISECOND;
        let skipped = TickSchedule {
            next_tick_nanos: jumped,
            last_overload_warning_nanos: jumped,
        };
        return (skipped, Some((behind_ms, ticks)));
    }

    (schedule, None)
}

/// Parks the ticker until the next deadline or a shutdown request.
///
/// Vanilla calls `pollTask` here to drain the server thread's queue.
/// Pumpkin's runtime continues to run those tasks while the ticker sleeps.
fn wait_until_next_tick(server: &Server, base: Instant, next_tick_nanos: i64) {
    loop {
        if server.stop_token.is_cancelled() {
            return;
        }

        let remaining = next_tick_nanos - elapsed_nanos(base);
        if remaining <= 0 {
            return;
        }

        std::thread::park_timeout(Duration::from_nanos(remaining as u64));
    }
}

fn elapsed_nanos(base: Instant) -> i64 {
    base.elapsed().as_nanos() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK_20_TPS: i64 = NANOSECONDS_PER_SECOND / 20;

    fn warned_at(nanos: i64) -> TickSchedule {
        TickSchedule {
            next_tick_nanos: 0,
            last_overload_warning_nanos: nanos,
        }
    }

    #[test]
    fn on_time_tick_does_not_skip() {
        let (schedule, skipped) = apply_overload_skip(TickSchedule::new(), 0, TICK_20_TPS);
        assert!(skipped.is_none());
        assert_eq!(schedule.next_tick_nanos, 0);
        assert_eq!(schedule.last_overload_warning_nanos, NEVER_WARNED);
    }

    #[test]
    fn short_lag_catch_up_does_not_skip() {
        let now = 60 * NANOSECONDS_PER_MILLISECOND;
        let (schedule, skipped) = apply_overload_skip(TickSchedule::new(), now, TICK_20_TPS);
        assert!(skipped.is_none());
        assert_eq!(schedule.next_tick_nanos, 0);
    }

    #[test]
    fn first_overload_warns_and_jumps_the_deadline() {
        let now = 3 * NANOSECONDS_PER_SECOND;
        let (schedule, skipped) = apply_overload_skip(TickSchedule::new(), now, TICK_20_TPS);
        let (behind_ms, ticks) = skipped.expect("the first overload always warns");
        assert_eq!((behind_ms, ticks), (3000, 60));
        assert_eq!(schedule.next_tick_nanos, 60 * TICK_20_TPS);
        assert_eq!(
            schedule.last_overload_warning_nanos,
            schedule.next_tick_nanos
        );
    }

    #[test]
    fn overload_warning_is_rate_limited() {
        let now = 3 * NANOSECONDS_PER_SECOND;
        let (schedule, skipped) = apply_overload_skip(warned_at(0), now, TICK_20_TPS);
        assert!(skipped.is_none());
        assert_eq!(schedule.last_overload_warning_nanos, 0);
        // Vanilla holds the deadline too, so the server catches up instead of skipping.
        assert_eq!(schedule.next_tick_nanos, 0);
    }

    #[test]
    fn sprint_resets_deadline_to_now() {
        let now = NANOSECONDS_PER_SECOND;
        let (schedule, skipped) = apply_overload_skip(TickSchedule::new(), now, 0);
        assert!(skipped.is_none());
        assert_eq!(schedule.next_tick_nanos, now);
        assert_eq!(schedule.last_overload_warning_nanos, now);
    }

    /// The deadline advances by one tick per loop while the server keeps up.
    #[test]
    fn deadline_advances_one_tick_per_loop() {
        let mut schedule = TickSchedule::new();

        for tick in 0..100i64 {
            let now = tick * TICK_20_TPS;
            let (updated, skipped) = apply_overload_skip(schedule, now, TICK_20_TPS);
            assert!(skipped.is_none());
            schedule = updated;
            schedule.next_tick_nanos += TICK_20_TPS;
        }

        assert_eq!(schedule.next_tick_nanos, 100 * TICK_20_TPS);
        assert_eq!(schedule.last_overload_warning_nanos, NEVER_WARNED);
    }
}
