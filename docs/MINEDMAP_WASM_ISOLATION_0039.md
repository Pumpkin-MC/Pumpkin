# 0039 — WASM scheduler isolation

The host previously submitted each due callback asynchronously and immediately
rescheduled it. A slow callback could accumulate pending guest calls. A per-task
RAII single-flight permit now coalesces missed periods, including cancellation
before first poll. This applies to scheduled callbacks in the WASM host (including
native WIT callbacks using that scheduler), not to ordinary game tick tasks.

The component named exactly `minedmap-pumpkin.wasm` is assigned a process-lifetime
Tokio runtime with two dedicated worker threads for its Store driver. Other
components keep their existing runtime. The guest ABI, map cache, aggregation,
player event subscriptions, packet limiter and rendering budgets are unchanged.
This isolates the Store's CPU execution but is not a separate process or a guarantee
against shared world locks, blocking event callbacks, or CPU saturation. Host API
calls can still contend for game data. Do not disable the packet limiter.

Validation: cargo test -p pumpkin-wasm-host isolation_0039_tests --locked;
full server build; test with the existing MinedMap component, fullrender and an
actual player moving/building. Confirm the startup isolation log, TPS, client
chunk loading and absence of disconnects. Check shutdown and restart. If still
reproducible, compare plugin removed versus plugin paused versus rendering and
inspect blocking event dispatch and packet processing. No cache reset required.
