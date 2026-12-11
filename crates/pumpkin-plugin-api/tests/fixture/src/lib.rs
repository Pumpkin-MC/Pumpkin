//! Components for v0.2 WIT contract tests.
#![cfg(target_family = "wasm")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

#[cfg(all(feature = "controlled-host", feature = "production-host"))]
compile_error!("Build one fixture feature at a time: controlled-host or production-host");
#[cfg(not(any(feature = "controlled-host", feature = "production-host")))]
compile_error!("Select a fixture feature: controlled-host or production-host");

#[cfg(feature = "controlled-host")]
pub mod command;
#[cfg(feature = "controlled-host")]
pub mod display;
#[cfg(feature = "controlled-host")]
pub mod enchantments;
#[cfg(feature = "controlled-host")]
pub mod entity;
pub mod event;
#[cfg(feature = "controlled-host")]
pub mod forms;
#[cfg(feature = "controlled-host")]
pub mod gametest;
#[cfg(feature = "controlled-host")]
pub mod item_stack;
#[cfg(feature = "controlled-host")]
pub mod logging;
#[cfg(feature = "controlled-host")]
pub mod player;
pub mod plugin;
#[cfg(feature = "controlled-host")]
pub mod recipe;
#[cfg(feature = "controlled-host")]
pub mod scheduler;
#[cfg(feature = "production-host")]
pub mod server;
pub mod support;
#[cfg(feature = "controlled-host")]
pub mod world;
