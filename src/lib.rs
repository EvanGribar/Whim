//! Whim: a compact coding agent runtime for hosted and local models.

pub mod agent;
pub mod answer_format;
pub mod checkpoint;
pub mod cli;
pub mod config;
pub mod context;
pub mod events;
pub mod fileio;
pub mod instructions;
pub mod loop_guard;
pub mod mcp;
pub mod message;
pub mod permissions;
pub mod process;
pub mod provider;
pub mod redact;
pub mod repetition;
pub mod secret;
pub mod text;
pub mod tools;
pub mod verify;
pub mod walk;
pub mod workspace;
