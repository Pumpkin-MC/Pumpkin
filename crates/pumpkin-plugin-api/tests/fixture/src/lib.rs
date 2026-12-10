//! Components for v0.2 WIT contract tests.
#![cfg(target_family = "wasm")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

#[cfg(all(feature = "sdk", feature = "protection"))]
compile_error!("Build one fixture feature at a time: sdk or protection");
#[cfg(not(any(feature = "sdk", feature = "protection")))]
compile_error!("Select a fixture feature: sdk or protection");

#[cfg(feature = "sdk")]
pub mod command;
#[cfg(feature = "sdk")]
pub mod display;
#[cfg(feature = "sdk")]
pub mod enchantments;
#[cfg(feature = "sdk")]
pub mod entity;
pub mod event;
#[cfg(feature = "sdk")]
pub mod forms;
#[cfg(feature = "sdk")]
pub mod gametest;
#[cfg(feature = "sdk")]
pub mod item_stack;
#[cfg(feature = "sdk")]
pub mod logging;
#[cfg(feature = "sdk")]
pub mod player;
pub mod plugin;
#[cfg(feature = "sdk")]
pub mod recipe;
#[cfg(feature = "sdk")]
pub mod scheduler;
#[cfg(feature = "protection")]
pub mod server;
pub mod support;
#[cfg(feature = "sdk")]
pub mod world;
