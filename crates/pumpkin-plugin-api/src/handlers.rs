//! The handler objects this crate passes to the server.
//!
//! Registering a handler writes it to the plugin's `handlers` stream, then passes its id to the
//! host call that registers it. The server reads the stream as it is written, so it already holds
//! the handler when that call runs. It owns the handler from then on and drops it once nothing can
//! call it any more.

use std::{
    future::Future,
    pin::pin,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
    task::{Context, Poll, Waker},
};

use wit_bindgen::{StreamReader, StreamResult, StreamWriter};

use crate::{
    Server,
    ai::ErasedAiGoal,
    commands::{ErasedCommandHandler, ErasedSuggestionHandler},
    events::ErasedEventHandler,
    host::{
        command::{
            CommandError, CommandSender, CommandSuggestions, ConsumedArgs, SuggestionRequest,
        },
        event::Event,
        world::{ChunkBuffer, Entity, GenerationPhase},
    },
    owner::{self, OwnerId},
    scheduler::TaskHandler,
    wit::exports::pumpkin::plugin::handlers::{
        AiGoal, ChunkGenerator, CommandHandler, EventHandler, GuestAiGoal, GuestChunkGenerator,
        GuestCommandHandler, GuestEventHandler, GuestSuggestionHandler, GuestTaskHandler, Handler,
        NewHandler, SuggestionHandler, TaskHandler as TaskHandlerResource,
    },
    worldgen::ErasedChunkGenerator,
};

/// A plugin's end of its handler stream.
struct Writer(StreamWriter<NewHandler>);

// SAFETY: a stream writer is the handle of the stream's writable end, which the host keeps in a
// locked table, and this crate only writes it with `WRITERS` held.
unsafe impl Send for Writer {}

static WRITERS: Mutex<Vec<(OwnerId, Writer)>> = Mutex::new(Vec::new());

/// Handler ids are unique across the component, whichever plugin registers them.
static NEXT_ID: AtomicU32 = AtomicU32::new(0);

fn writers() -> std::sync::MutexGuard<'static, Vec<(OwnerId, Writer)>> {
    WRITERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Opens `owner`'s handler stream and returns the end the server reads.
pub(crate) fn open(owner: OwnerId) -> StreamReader<NewHandler> {
    let (writer, reader) = crate::wit::wit_stream::new::<NewHandler>();
    let mut writers = writers();
    writers.retain(|(entry, _)| *entry != owner);
    writers.push((owner, Writer(writer)));
    reader
}

/// Closes `owner`'s handler stream, once it has unloaded.
pub(crate) fn close(owner: OwnerId) {
    writers().retain(|(entry, _)| *entry != owner);
}

/// Hands `handler` to the server for the plugin the running code belongs to and returns the id
/// to register it under.
fn send(handler: Handler) -> u32 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let owner = owner::current();
    let mut writers = writers();
    let Some((_, Writer(writer))) = writers.iter_mut().find(|(entry, _)| *entry == owner) else {
        tracing::error!(
            id,
            "A handler was registered outside a call into its plugin, so the server never gets it"
        );
        return id;
    };
    if let Err(problem) = write_now(writer, NewHandler { id, handler }) {
        tracing::error!(id, "The server did not take a handler: {problem}");
    }
    id
}

/// Writes `item` without awaiting. The server takes it while the write runs, so the write
/// completes on its first poll.
fn write_now(writer: &mut StreamWriter<NewHandler>, item: NewHandler) -> Result<(), &'static str> {
    let mut write = pin!(writer.write(vec![item]));
    let result = match write.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready((result, _)) => result,
        // The server may still have taken it while the write was being cancelled.
        Poll::Pending => write.cancel().0,
    };
    match result {
        StreamResult::Complete(1) => Ok(()),
        StreamResult::Dropped => Err("it stopped reading this plugin's handlers"),
        _ => Err("the write did not complete"),
    }
}

pub(crate) fn send_event(handler: Box<dyn ErasedEventHandler>) -> u32 {
    send(Handler::Event(EventHandler::new(EventObject {
        owner: owner::current(),
        handler,
    })))
}

pub(crate) fn send_command(handler: Box<dyn ErasedCommandHandler>) -> u32 {
    send(Handler::Command(CommandHandler::new(CommandObject {
        owner: owner::current(),
        handler,
    })))
}

pub(crate) fn send_suggestion(handler: Box<dyn ErasedSuggestionHandler>) -> u32 {
    send(Handler::Suggestion(SuggestionHandler::new(
        SuggestionObject {
            owner: owner::current(),
            handler,
        },
    )))
}

pub(crate) fn send_task(task: TaskHandler) -> u32 {
    send(Handler::Task(TaskHandlerResource::new(TaskObject {
        owner: owner::current(),
        task,
    })))
}

pub(crate) fn send_ai_goal(goal: Box<dyn ErasedAiGoal>) -> u32 {
    send(Handler::AiGoal(AiGoal::new(AiGoalObject {
        owner: owner::current(),
        goal,
    })))
}

pub(crate) fn send_chunk_generator(generator: Box<dyn ErasedChunkGenerator>) -> u32 {
    send(Handler::ChunkGenerator(ChunkGenerator::new(
        ChunkGeneratorObject {
            owner: owner::current(),
            generator,
        },
    )))
}

// The objects below are what `register_plugin!` exports as the `handlers` resources. Each runs its
// handler as the plugin that registered it.

#[doc(hidden)]
pub struct EventObject {
    owner: OwnerId,
    handler: Box<dyn ErasedEventHandler>,
}

impl GuestEventHandler for EventObject {
    async fn handle(&self, server: Server, event: &Event) {
        owner::scope(self.owner, self.handler.handle_erased(server, event)).await;
    }
}

#[doc(hidden)]
pub struct CommandObject {
    owner: OwnerId,
    handler: Box<dyn ErasedCommandHandler>,
}

impl GuestCommandHandler for CommandObject {
    async fn execute(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        owner::scope(self.owner, self.handler.handle_erased(sender, server, args)).await
    }
}

#[doc(hidden)]
pub struct SuggestionObject {
    owner: OwnerId,
    handler: Box<dyn ErasedSuggestionHandler>,
}

impl GuestSuggestionHandler for SuggestionObject {
    async fn suggest(
        &self,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        owner::scope(
            self.owner,
            self.handler.suggest_erased(sender, server, request),
        )
        .await
    }
}

#[doc(hidden)]
pub struct TaskObject {
    owner: OwnerId,
    task: TaskHandler,
}

impl GuestTaskHandler for TaskObject {
    async fn run(&self, server: Server) {
        if let Some(future) = self.task.start(server) {
            owner::scope(self.owner, future).await;
        }
    }
}

#[doc(hidden)]
pub struct AiGoalObject {
    owner: OwnerId,
    goal: Box<dyn ErasedAiGoal>,
}

impl GuestAiGoal for AiGoalObject {
    async fn can_start(&self, server: Server, entity: Entity) -> bool {
        owner::scope(self.owner, self.goal.can_start(server, entity)).await
    }

    async fn should_continue(&self, server: Server, entity: Entity) -> bool {
        owner::scope(self.owner, self.goal.should_continue(server, entity)).await
    }

    async fn start(&self, server: Server, entity: Entity) {
        owner::scope(self.owner, self.goal.start(server, entity)).await;
    }

    async fn tick(&self, server: Server, entity: Entity) {
        owner::scope(self.owner, self.goal.tick(server, entity)).await;
    }

    async fn stop(&self, server: Server, entity: Entity) {
        owner::scope(self.owner, self.goal.stop(server, entity)).await;
    }
}

#[doc(hidden)]
pub struct ChunkGeneratorObject {
    owner: OwnerId,
    generator: Box<dyn ErasedChunkGenerator>,
}

impl GuestChunkGenerator for ChunkGeneratorObject {
    async fn generate(&self, phase: GenerationPhase, chunk: ChunkBuffer) {
        owner::scope(self.owner, self.generator.generate(phase, chunk)).await;
    }
}
