//! Orchestration: the MAP/PBAP engine, and its daemon mode driven through JSON lines.

#[cfg(feature = "notify")]
pub mod daemon;
pub mod engine;
pub mod json_lines;
