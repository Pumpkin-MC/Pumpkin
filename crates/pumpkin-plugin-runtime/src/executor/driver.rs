use std::{
    future::poll_fn,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::{
    FutureExt, StreamExt,
    future::{Fuse, FusedFuture},
    stream::FuturesUnordered,
};
use tokio::sync::{mpsc, oneshot};
use wasmtime::{Store, component::Accessor};

use super::jobs::{AccessorJob, GuestStoreJob, StoreFuture, StoreJob};
use crate::lifecycle::{DriverError, DriverState, Lifecycle};

pub(super) enum StoreMessage<T> {
    Call(Box<dyn StoreJob<T>>),
    GuestCall(Box<dyn GuestStoreJob<T>>),
    Shutdown(Box<dyn StoreJob<T>>),
}

pub(super) enum ControlMessage {
    Dropped,
    Discarded,
}

fn control_result(message: Option<&ControlMessage>) -> wasmtime::Result<()> {
    match message {
        Some(ControlMessage::Dropped) => Err(wasmtime::Error::msg(
            "Wasm plugin store lifecycle control was dropped before shutdown",
        )),
        Some(ControlMessage::Discarded) => Ok(()),
        None => Err(wasmtime::Error::msg(
            "Wasm plugin store submission channel closed before shutdown",
        )),
    }
}

// TODO: one `spawn_accessor_job` helper for the four identical accessor job spawns here and
// in `run_shutdown_with_accessor` and `run_concurrent_driver`.
async fn drain_active_calls_with_accessor<T: Send + 'static>(
    accessor: &Accessor<T>,
    active_calls: &mut FuturesUnordered<wasmtime::component::JoinHandle>,
    accessor_receiver: &mut mpsc::UnboundedReceiver<Box<dyn AccessorJob<T>>>,
) -> wasmtime::Result<()> {
    while !active_calls.is_empty() {
        tokio::select! {
            biased;
            Some(()) = active_calls.next() => {}
            Some(accessor_job) = accessor_receiver.recv() => {
                active_calls.push(
                    accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                );
            }
        }
    }
    Ok(())
}

async fn run_shutdown_with_accessor<T: Send + 'static>(
    accessor: &Accessor<T>,
    active_calls: &mut FuturesUnordered<wasmtime::component::JoinHandle>,
    accessor_receiver: &mut mpsc::UnboundedReceiver<Box<dyn AccessorJob<T>>>,
    job: Box<dyn StoreJob<T>>,
) -> wasmtime::Result<()> {
    let shutdown_fut = job.run_concurrent(accessor);
    tokio::pin!(shutdown_fut);
    let result = loop {
        tokio::select! {
            res = &mut shutdown_fut => break res,
            Some(()) = active_calls.next(), if !active_calls.is_empty() => {}
            Some(accessor_job) = accessor_receiver.recv() => {
                active_calls.push(
                    accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                );
            }
        }
    };
    drain_active_calls_with_accessor(accessor, active_calls, accessor_receiver).await?;
    result
}

// TODO: the `StoreMessage` match exists twice (accepting and draining); move it into one helper
// and drop the `too_many_lines` allow.
#[allow(clippy::too_many_lines)]
pub(super) async fn run_concurrent_driver<T>(
    mut store: Store<T>,
    mut receiver: mpsc::Receiver<StoreMessage<T>>,
    mut accessor_receiver: mpsc::UnboundedReceiver<Box<dyn AccessorJob<T>>>,
    mut control: mpsc::UnboundedReceiver<ControlMessage>,
    lifecycle: Arc<Lifecycle>,
    ready: oneshot::Sender<()>,
    policy_name: &'static str,
) where
    T: Send + 'static,
{
    let loop_lifecycle = Arc::clone(&lifecycle);
    let result = store
        .run_concurrent(async move |accessor| -> wasmtime::Result<()> {
            loop_lifecycle.transition(DriverState::Accepting);
            let _ = ready.send(());
            let mut active_calls = FuturesUnordered::new();
            // A Store mutation can wait for a region. Leave later submissions in
            // the bounded queue while active guests and their imports make progress.
            let mut store_call: Fuse<StoreFuture<'_, ()>> = Fuse::terminated();

            loop {
                let message = tokio::select! {
                    result = &mut store_call, if !store_call.is_terminated() => {
                        result?;
                        continue;
                    }
                    Some(()) = active_calls.next(), if !active_calls.is_empty() => {
                        continue;
                    }
                    Some(control_message) = control.recv() => {
                        loop_lifecycle.transition(DriverState::Draining);
                        receiver.close();
                        loop {
                            let message = tokio::select! {
                                result = &mut store_call, if !store_call.is_terminated() => {
                                    result?;
                                    continue;
                                }
                                Some(()) = active_calls.next(), if !active_calls.is_empty() => {
                                    continue;
                                }
                                Some(accessor_job) = accessor_receiver.recv() => {
                                    active_calls.push(
                                        accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                                    );
                                    continue;
                                }
                                message = receiver.recv(), if store_call.is_terminated() => message,
                            };
                            let Some(message) = message else {
                                break;
                            };
                            match message {
                                StoreMessage::Call(job) => {
                                    store_call = job.run_concurrent(accessor).fuse();
                                }
                                StoreMessage::GuestCall(job) => {
                                    active_calls.push(accessor.spawn(async move |accessor| job.run_concurrent(accessor).await)?);
                                }
                                StoreMessage::Shutdown(job) => {
                                    drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                                    loop_lifecycle.transition(DriverState::Stopping);
                                    let result = run_shutdown_with_accessor(accessor, &mut active_calls, &mut accessor_receiver, job).await;
                                    poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                                    return result;
                                }
                            }
                        }
                        drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                        loop_lifecycle.transition(DriverState::Stopping);
                        poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                        return control_result(Some(&control_message));
                    }
                    Some(accessor_job) = accessor_receiver.recv() => {
                        active_calls.push(
                            accessor.spawn(async move |accessor| accessor_job.run(accessor).await)?,
                        );
                        continue;
                    }
                    message = receiver.recv(), if store_call.is_terminated() => message,
                };
                let Some(message) = message else {
                    loop_lifecycle.transition(DriverState::Draining);
                    drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                    // The owner may have closed the submission channel while its control signal is still pending
                    let control_message = control.recv().await;
                    loop_lifecycle.transition(DriverState::Stopping);
                    poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                    return control_result(control_message.as_ref());
                };

                match message {
                    StoreMessage::Call(job) => {
                        store_call = job.run_concurrent(accessor).fuse();
                    }
                    StoreMessage::GuestCall(job) => {
                        active_calls.push(accessor.spawn(async move |accessor| job.run_concurrent(accessor).await)?);
                    }
                    StoreMessage::Shutdown(job) => {
                        loop_lifecycle.transition(DriverState::Draining);
                        receiver.close();
                        drain_active_calls_with_accessor(accessor, &mut active_calls, &mut accessor_receiver).await?;
                        loop_lifecycle.transition(DriverState::Stopping);
                        let result = run_shutdown_with_accessor(accessor, &mut active_calls, &mut accessor_receiver, job).await;
                        poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                        return result;
                    }
                }
            }
        })
        .await;
    drop(store);

    match result {
        Ok(Ok(())) => lifecycle.transition(DriverState::Stopped),
        Ok(Err(error)) | Err(error) => {
            let error = Arc::new(DriverError::new(format!("{error:#}")));
            tracing::error!(
                %error,
                wasm_plugin_policy = policy_name,
                "Wasm plugin store driver stopped"
            );
            lifecycle.transition(DriverState::Failed(error));
        }
    }
}

pub(super) struct DriverTaskGuard {
    pub(super) lifecycle: Arc<Lifecycle>,
    accepting: Arc<AtomicBool>,
    armed: bool,
}

impl DriverTaskGuard {
    pub(super) const fn new(lifecycle: Arc<Lifecycle>, accepting: Arc<AtomicBool>) -> Self {
        Self {
            lifecycle,
            accepting,
            armed: true,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.accepting.store(false, Ordering::Release);
        self.armed = false;
    }
}

impl Drop for DriverTaskGuard {
    fn drop(&mut self) {
        if self.armed {
            self.accepting.store(false, Ordering::Release);
            self.lifecycle
                .transition(DriverState::Failed(Arc::new(DriverError::new(
                    "Wasm plugin store driver task ended without reporting a terminal state",
                ))));
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use tokio::{
        sync::{mpsc, oneshot},
        time::{Duration, timeout},
    };
    use wasmtime::{Config, Engine, Store};

    use super::{ControlMessage, DriverState, Lifecycle, run_concurrent_driver};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submission_close_waits_for_owner_control() {
        submission_close_waits_for_owner_control_in().await;
    }

    async fn submission_close_waits_for_owner_control_in() {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        config.concurrency_support(true);
        let engine = Engine::new(&config).expect("test engine");
        let store = Store::new(&engine, ());
        let (sender, receiver) = mpsc::channel(1);
        let (_accessor_sender, accessor_receiver) = mpsc::unbounded_channel();
        let (control_sender, control_receiver) = mpsc::unbounded_channel();
        let lifecycle = Lifecycle::new();
        let (ready_sender, ready) = oneshot::channel();
        let driver = tokio::spawn(run_concurrent_driver(
            store,
            receiver,
            accessor_receiver,
            control_receiver,
            Arc::clone(&lifecycle),
            ready_sender,
            "test",
        ));

        timeout(Duration::from_secs(10), async {
            ready.await.expect("driver should become ready");
            drop(sender);
            while lifecycle.state() != DriverState::Draining {
                tokio::task::yield_now().await;
            }
            assert!(control_sender.send(ControlMessage::Dropped).is_ok());
            driver.await.expect("driver task should finish");
        })
        .await
        .expect("owner control should stop the driver");

        let mut join = lifecycle.subscribe();
        let error = join
            .wait()
            .await
            .expect_err("owner drop should fail the driver");
        assert!(error.to_string().contains("control was dropped"));
    }
}
