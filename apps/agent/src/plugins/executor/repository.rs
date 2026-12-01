//! `repository.open` of plugin API 1.13: opens a repository of a project
//! in the IDE the user chose for it.
//!
//! Work in progress: until the host side lands, the agent answers
//! `unavailable`, and its `PLUGIN_API` stays below 1.13, so no plugin that
//! needs it is installed.

use deckpilot_plugin_abi::privileged::RepositoryOpen;
use deckpilot_plugin_abi::{CallErrorCode, CallResult};
use deckpilot_plugin_broker::PluginId;

use super::Executor;

impl Executor {
    /// `repository.open`, which the broker allowed.
    pub(super) fn open_repository(
        &self,
        _plugin: &PluginId,
        _request: &RepositoryOpen,
    ) -> CallResult {
        CallResult::error(
            CallErrorCode::Unavailable,
            "unavailable: repository.open is not carried out by this agent yet",
        )
    }
}
