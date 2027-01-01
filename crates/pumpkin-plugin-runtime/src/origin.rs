use pumpkin_scheduler::RegionContext;

tokio::task_local! {
    pub(crate) static INVOCATION_ID: u64;
}

/// Identifies the invocation and region that started a Wasmtime task group.
/// A chain can contain several nested calls, each with its own region access.
#[derive(Clone)]
pub struct TaskOrigin {
    pub id: u64,
    pub region: Option<RegionContext>,
}
