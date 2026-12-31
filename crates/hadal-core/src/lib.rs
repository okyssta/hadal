//! Hadal core: provider-agnostic agent runtime.
//!
//! Design rules:
//! - The conversation prefix is append-only so provider prompt caches stay warm.
//! - Capability lives in tools/plugins/skills, not in the turn loop.
//! - Every effect the model can have is a named tool with an auditable event.

pub mod agent;
pub mod agui_client;
pub mod attachment;
pub mod cache;
pub mod config;
pub mod error;
pub mod events;
pub mod hermes;
pub mod hooks;
pub mod instructions;
pub mod mcp;
pub mod mcp_http;
pub mod memory;
pub mod model;
pub mod oauth;
pub mod openclaw;
pub mod provider;
pub mod skills;
pub mod store;
pub mod tools;

pub use error::{HadalError, Result};
