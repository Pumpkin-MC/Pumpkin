//! Setter argument ownership follows wit-bindgen's analysis of the full record,
//! including lists and owned resources nested inside other types.

use super::{Event, EventAccessError, EventKind, EventRef, EventType};

include!("../generated/event_bindings.rs");
