use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, ThreadId},
};

use pumpkin_scheduler::RegionContext;
use wasmtime::component::{TaskGroupHook, TaskGroupId};

use crate::chain::ReentryContext;

/// Records which plugin call started a callback and which regions it may access.
#[derive(Clone)]
pub struct InvocationContext {
    pub reentry: ReentryContext,
    pub region: Option<RegionContext>,
}

#[derive(Clone)]
pub enum TaskOrigin {
    /// Runs without a region context, so it cannot inherit a previous call's region access.
    Unscoped,
    Invocation(InvocationContext),
}

#[derive(Default)]
struct GroupContexts {
    groups: HashMap<TaskGroupId, TaskOrigin>,
    // A Store handle can be queried from other threads while Wasmtime polls a host import.
    active: Option<(TaskGroupId, ThreadId)>,
}

#[derive(Default)]
struct OriginState {
    enabled: AtomicBool,
    contexts: Mutex<GroupContexts>,
}

/// Wasmtime runs host imports outside the caller's future. Task groups preserve the
///
/// originating invocation when calls interleave. Without that context, a resumed import
/// could inherit region access from a different invocation.
#[derive(Clone, Default)]
pub struct InvocationOrigins(Arc<OriginState>);

impl InvocationOrigins {
    pub fn current(&self) -> Option<TaskOrigin> {
        if !self.0.enabled.load(Ordering::Acquire) {
            return None;
        }
        let groups = self
            .0
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (id, worker) = groups.active?;
        (worker == thread::current().id()).then(|| {
            groups
                .groups
                .get(&id)
                .cloned()
                .unwrap_or(TaskOrigin::Unscoped)
        })
    }
}

impl TaskGroupHook for InvocationOrigins {
    fn handle_start(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        let region = RegionContext::current();
        if region.is_some() {
            self.0.enabled.store(true, Ordering::Release);
        }
        // Keep unowned calls on the existing path until a region invocation appears.
        if !self.0.enabled.load(Ordering::Acquire) {
            return Ok(());
        }
        let context =
            ReentryContext::current().map(|reentry| InvocationContext { reentry, region });
        self.0
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .groups
            .insert(
                id,
                context.map_or(TaskOrigin::Unscoped, TaskOrigin::Invocation),
            );
        Ok(())
    }

    fn handle_enter(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        if !self.0.enabled.load(Ordering::Acquire) {
            return Ok(());
        }
        self.0
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active = Some((id, thread::current().id()));
        Ok(())
    }

    fn handle_exit(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        if !self.0.enabled.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut groups = self
            .0
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if groups.active.is_some_and(|(active, _)| active == id) {
            groups.active = None;
        }
        Ok(())
    }

    fn handle_finish(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        if !self.0.enabled.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut groups = self
            .0
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        groups.groups.remove(&id);
        if groups.active.is_some_and(|(active, _)| active == id) {
            groups.active = None;
        }
        Ok(())
    }
}
