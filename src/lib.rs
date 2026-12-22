//! Whim: a compact, local-first coding agent runtime.

pub mod agent;
pub mod answer_format;
pub mod checkpoint;
pub mod cli;
pub mod command_rules;
pub mod config;
pub mod context;
pub mod diff;
pub mod events;
pub mod fileio;
pub mod input;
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
