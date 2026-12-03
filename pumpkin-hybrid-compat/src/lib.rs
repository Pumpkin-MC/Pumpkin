#[cfg(target_os = "linux")]
pub mod aot;

pub mod checksum;
pub mod content_host;
pub mod fabric_sync;

#[cfg(target_os = "linux")]
pub mod jar_reader;

#[cfg(target_os = "linux")]
pub mod remap;

#[cfg(target_os = "linux")]
pub mod worldgen;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
