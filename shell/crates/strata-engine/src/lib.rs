//! Engine line protocol and process supervision.
//!
//! The Strata engine runs as `strata-engine.exe --serve` and speaks a small
//! stdin/stdout line protocol ([`protocol`]).  [`EngineClient`] spawns it, keeps a pump task on its
//! stdout, and drives one request at a time; [`StopHandle`] lets the HTTP layer cancel a stream.
//!
//! The parser is deliberately tolerant: a new upstream line type is logged and ignored, not fatal.

pub mod batch;
pub mod client;
pub mod protocol;

pub use batch::{BatchDone, BatchEvent, BatchHub, SlotGuard};
pub use client::{EngineClient, EngineConfig, EngineError, GenerateRequest, StopHandle};
pub use protocol::{parse_line, DoneInfo, EngineEvent, LogprobInfo};
