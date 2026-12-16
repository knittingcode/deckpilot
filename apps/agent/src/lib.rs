//! DeckPilot background agent.
//!
//! The agent owns device communication and action execution. It keeps
//! running without the configuration app, which talks to it over local IPC.
//! See `docs/background-agent.md` for the architecture.

pub mod animation;
pub mod autostart;
pub mod crash;
mod devices;
pub mod diagnose;
pub mod effects;
pub mod instance;
pub mod launcher;
pub mod marquee;
pub mod notifications;
pub mod output;
pub mod perf;
pub mod plugin_dialogs;
pub mod plugins;
pub mod render;
mod server;
pub mod service;
mod terminal;
pub mod tray;

pub use instance::{InstanceLock, LockError, STARTUP_LOCK_WAIT};
pub use service::{
    AUTO_LOCK_CHECK, Agent, AgentError, AgentHandle, AgentOptions, Clock, GestureHooks,
    RetryPolicy, TrayCommand, UNLOCK_WINDOW, WORKFLOW_SUMMARY_WINDOW, WindowOpener,
    default_options, system_clock,
};
pub use service::{
    Ignored, PressContext, WorkSessionOperation, WorkSessionOutcome, WorkSessionRequest,
};
