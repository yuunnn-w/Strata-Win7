//! `strata-server` as a library, so the HTTP surface can be exercised in-process.

pub mod agent;
pub mod api;
pub mod config;
pub mod conv_cache;
pub mod engine;
pub mod generation;
pub mod generation_batch;
pub mod hardware;
pub mod inference;
pub mod routes;
pub mod state;
pub mod vision;

pub const UPSTREAM_VERSION: &str = "0.2.36.1";
