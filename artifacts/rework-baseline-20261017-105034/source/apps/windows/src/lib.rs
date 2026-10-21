pub mod engine;
pub mod files;
#[cfg(windows)]
pub mod gui;
pub mod link;
#[cfg(windows)]
pub mod native;
pub mod protocol;
#[cfg(windows)]
pub mod storage;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
