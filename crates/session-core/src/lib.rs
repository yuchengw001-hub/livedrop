//! LiveDrop's production session, shared by native desktop front ends.
//! OS input, clipboard, permissions, identity storage and drag UI stay behind
//! the Desktop boundary; moving code here does not establish macOS support.
pub mod bundle;
pub mod diagnostics;
pub mod engine;
pub mod files;
pub mod link;
pub mod protocol;
pub mod virtual_files;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
