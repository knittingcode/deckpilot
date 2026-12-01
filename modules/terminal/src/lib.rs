//! The `terminal` feature module: runs a program in an interactive
//! terminal session of the agent (`terminal.run`, `docs/terminal.md`).
//!
//! The session is the agent's: the configuration app shows it in
//! Terminals, where the user reads the program's output and answers its
//! prompts, and it keeps running when the window is closed. The action
//! starts the session and returns at once with its id; it does not wait
//! for the program.
//!
//! Safety, as for `system.run-command`:
//!
//! - The program is a resource bound on this computer (an absolute path or
//!   a name on `PATH`), so an imported profile cannot name one; arguments
//!   are a list and nothing goes through a shell unless the user chose a
//!   shell as the program.
//! - Keys start sessions only once the user allowed it on this computer
//!   ([`ALLOW_SESSIONS`], never exported or imported).
//! - The agent applies its own rules on top (the environment, batch files
//!   on Windows, the number of sessions).

use std::collections::BTreeMap;
use std::path::PathBuf;

use deckpilot_core::graph::{ActionEffect, NodeSpec, OutputSpec, ValueKind};
use deckpilot_core::terminal::TerminalRun;
use deckpilot_core::{
    ActionHandler, ActionParameters, ActionResult, ActionType, ActionTypeId, Capability,
    ExecutionContext, FeatureModule, ModuleId, ModuleManifest, ModulePage, Os, ParameterKind,
    ParameterSpec, ParameterValue, Portability, ResourceKind, SettingScope,
};
use deckpilot_module_system::support;

pub const MODULE_ID: &str = "terminal";
/// Module setting: keys may start terminal sessions on this computer.
pub const ALLOW_SESSIONS: &str = "allowSessions";
/// Module setting: the executables terminal sessions may run on this
/// computer, one absolute path per line; empty by default. It applies to
/// sessions the app starts too; adding one is the user's consent.
pub const ALLOWED_EXECUTABLES: &str = "executableAllowList";
/// Most allowed executables.
pub const MAX_ALLOWED_EXECUTABLES: usize = 64;
/// `terminal.run`.
pub const RUN: &str = "terminal.run";
/// The Terminals page of the app.
pub const PAGE_ID: &str = "terminals";
/// Longest session title, in characters.
pub const MAX_TITLE: usize = 80;

/// Stable error codes of the module's action, besides those of
/// `system.run-command`'s rules (`invalid-path`, `not-found`,
/// `invalid-arguments`) and of the core (`deckpilot_core::terminal::codes`).
pub mod codes {
    /// Starting terminal sessions from keys is not allowed on this
    /// computer.
    pub const SESSIONS_DISABLED: &str = "terminal-sessions-disabled";
}

/// # Panics
///
/// Never: the identifier is a valid constant.
pub fn module_id() -> ModuleId {
    ModuleId::new(MODULE_ID).expect("the module id is valid")
}

/// # Panics
///
/// Never: the identifier is a valid constant.
pub fn run_id() -> ActionTypeId {
    ActionTypeId::new(RUN).expect("the action type id is valid")
}

#[derive(Debug)]
pub struct TerminalModule {
    manifest: ModuleManifest,
}

impl TerminalModule {
    pub fn new() -> Self {
        Self {
            manifest: ModuleManifest {
                id: module_id(),
                version: env!("CARGO_PKG_VERSION").into(),
                name: "Terminal".into(),
                description: "Runs programs in interactive terminal sessions that you see \
                              and answer in Terminals."
                    .into(),
                // Not on Windows yet: the agent's ConPTY sessions do not
                // work there (docs/terminal.md).
                platforms: vec![Os::MacOs, Os::Linux],
                pages: vec![ModulePage {
                    id: PAGE_ID.into(),
                    title: "Terminals".into(),
                    icon: "terminal".into(),
                    order: 30,
                }],
                capabilities: vec![Capability::MachineResources, Capability::ProcessExecution],
                config: vec![
                    ParameterSpec {
                        key: ALLOW_SESSIONS.into(),
                        label: "Allow keys to start terminal sessions".into(),
                        description: Some(
                            "Lets “Run in terminal” start the programs bound as resources on this \
                         computer. Off by default; never exported or imported."
                                .into(),
                        ),
                        kind: ParameterKind::Boolean,
                        required: true,
                        default: Some(ParameterValue::Boolean(false)),
                    },
                    ParameterSpec {
                        key: ALLOWED_EXECUTABLES.into(),
                        label: "Allowed executables".into(),
                        description: Some(
                            "The only programs terminal sessions may run on this computer, one \
                         absolute path per line. Programs that act as another user (sudo, su, \
                         runas, …) and container runtimes never run, even when listed. Never \
                         exported or imported."
                                .into(),
                        ),
                        kind: ParameterKind::Lines {
                            item_label: Some("Executable".into()),
                            max_items: Some(MAX_ALLOWED_EXECUTABLES),
                            max_length: Some(4096),
                        },
                        required: false,
                        default: None,
                    },
                ],
                dependencies: Vec::new(),
                enabled_by_default: true,
                portability: Portability {
                    version: 1,
                    settings: BTreeMap::from([
                        (ALLOW_SESSIONS.to_owned(), SettingScope::MachineSpecific),
                        (
                            ALLOWED_EXECUTABLES.to_owned(),
                            SettingScope::MachineSpecific,
                        ),
                    ]),
                },
                migrations: Vec::new(),
                windows: Vec::new(),
                variables: Vec::new(),
            },
        }
    }
}

impl Default for TerminalModule {
    fn default() -> Self {
        Self::new()
    }
}

impl FeatureModule for TerminalModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn action_handlers(&self, config: &ActionParameters) -> Vec<Box<dyn ActionHandler>> {
        let allowed = config.boolean(ALLOW_SESSIONS).unwrap_or(false);
        vec![Box::new(Run::new(allowed))]
    }
}

fn parameter(key: &str, label: &str, kind: ParameterKind, description: &str) -> ParameterSpec {
    ParameterSpec {
        key: key.into(),
        label: label.into(),
        description: Some(description.into()),
        kind,
        required: false,
        default: None,
    }
}

/// `terminal.run`: starts a program bound as a resource, with arguments,
/// in a terminal session.
#[derive(Debug)]
pub struct Run {
    definition: ActionType,
    allowed: bool,
}

impl Run {
    pub fn new(allowed: bool) -> Self {
        let mut program = parameter(
            "program",
            "Program",
            ParameterKind::Resource { kind: None },
            "A resource bound to an absolute path or a program name on PATH.",
        );
        program.required = true;
        Self {
            definition: ActionType {
                editor_navigation: None,
                title: None,
                id: run_id(),
                name: "Run in terminal".into(),
                description: "Runs a program bound as a resource with arguments, without a \
                              shell, in a terminal session you can type into in DeckPilot. \
                              Must be allowed in the Terminal settings."
                    .into(),
                category: "Terminal".into(),
                parameters: vec![
                    program,
                    parameter(
                        "arguments",
                        "Arguments",
                        ParameterKind::Lines {
                            item_label: Some("Argument".into()),
                            max_items: Some(support::MAX_ARGUMENTS),
                            max_length: Some(support::MAX_ARGUMENT_CHARS),
                        },
                        "Each argument is passed as it is: nothing is split on spaces or \
                         interpreted by a shell.",
                    ),
                    parameter(
                        "workingDirectory",
                        "Working folder",
                        ParameterKind::Resource {
                            kind: Some(ResourceKind::Directory),
                        },
                        "Your home folder when empty.",
                    ),
                    parameter(
                        "title",
                        "Session title",
                        ParameterKind::Text {
                            multiline: false,
                            max_length: Some(MAX_TITLE),
                        },
                        "Shown in Terminals; the program's name when empty.",
                    ),
                ],
                requires_project: false,
                deprecated: false,
                controls: Some(deckpilot_core::ActionControls::keys()),
                contexts: Some(deckpilot_core::ActionContexts::of([
                    deckpilot_core::ActionContext::Key,
                    deckpilot_core::ActionContext::Gesture,
                    deckpilot_core::ActionContext::Sequence,
                    deckpilot_core::ActionContext::Workflow,
                ])),
                node: NodeSpec {
                    icon: Some("terminal".into()),
                    outputs: vec![OutputSpec::new(
                        "session",
                        "Terminal session",
                        ValueKind::Integer,
                    )],
                    timeout_ms: 15_000,
                    retry_safe: false,
                    idempotent: false,
                    effect: ActionEffect::Modifies,
                    ..NodeSpec::default()
                },
            },
            allowed,
        }
    }

    fn run(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<ActionResult, ActionResult> {
        if !self.allowed {
            return Err(ActionResult::error(
                codes::SESSIONS_DISABLED,
                format!(
                    "keys may not start terminal sessions on this computer; turn on “Allow keys \
                     to start terminal sessions” ({ALLOW_SESSIONS}) in Settings → Modules → Terminal"
                ),
            ));
        }
        let value = support::resolve(context, parameters.resource("program"), None, "program")?;
        let program = support::program(&value)?;
        let args = support::arguments(parameters.text("arguments"))?;
        let cwd = match parameters.resource("workingDirectory") {
            Some(reference) => Some(support::existing(
                PathBuf::from(support::resolve(
                    context,
                    Some(reference),
                    Some(ResourceKind::Directory),
                    "working folder",
                )?),
                true,
            )?),
            None => None,
        };
        let title = parameters
            .text("title")
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| {
                t.chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_TITLE)
                    .collect()
            });
        let name = program
            .file_name()
            .map_or_else(|| value.clone(), |n| n.to_string_lossy().into_owned());
        let session = context
            .start_terminal(&TerminalRun {
                program,
                args,
                cwd,
                title,
            })
            .map_err(|(code, message)| ActionResult::error(code, format!("{name}: {message}")))?;
        Ok(
            ActionResult::success(format!("{name} runs in terminal session {session}"))
                .with_data("session", session.to_string()),
        )
    }
}

impl ActionHandler for Run {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        self.run(parameters, context)
            .unwrap_or_else(|failure| failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckpilot_core::terminal::TerminalLauncher;
    use deckpilot_core::{
        MachineConfig, MachineResourceBinding, Os, Profile, ResourceKey, ResourceRef,
    };
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct Recorded(Mutex<Vec<TerminalRun>>);

    impl TerminalLauncher for Recorded {
        fn start(&self, run: &TerminalRun) -> Result<u64, (&'static str, String)> {
            let mut runs = self.0.lock().unwrap();
            runs.push(run.clone());
            Ok(runs.len() as u64)
        }
    }

    fn program_on_this_computer() -> String {
        if cfg!(windows) {
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into())
        } else {
            "/bin/sh".into()
        }
    }

    fn machine() -> MachineConfig {
        let mut machine = MachineConfig::new(Os::current());
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("bonprix").unwrap(),
            kind: ResourceKind::Other,
            value: program_on_this_computer(),
        });
        machine
    }

    fn parameters() -> ActionParameters {
        ActionParameters::new()
            .with(
                "program",
                ParameterValue::Resource(ResourceRef::Fixed {
                    key: ResourceKey::new("bonprix").unwrap(),
                }),
            )
            .with(
                "arguments",
                ParameterValue::Text("start\n--stage test".into()),
            )
            .with("title", ParameterValue::Text("Bonprix".into()))
    }

    #[test]
    fn a_session_starts_only_when_allowed_on_this_computer() {
        let profile = Profile::new("Work");
        let machine = machine();
        let launcher = Recorded::default();
        let context = ExecutionContext::new(&profile, None, &machine).with_terminals(&launcher);

        let refused = Run::new(false).execute(&parameters(), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::SESSIONS_DISABLED));
        assert!(launcher.0.lock().unwrap().is_empty());

        let started = Run::new(true).execute(&parameters(), &context);
        assert!(started.is_success(), "{started:?}");
        assert_eq!(started.data.get("session").map(String::as_str), Some("1"));
        let runs = launcher.0.lock().unwrap();
        assert_eq!(runs[0].args, ["start", "--stage test"]);
        assert_eq!(runs[0].title.as_deref(), Some("Bonprix"));
        assert_eq!(runs[0].cwd, None);
    }

    #[test]
    fn without_a_launcher_the_action_says_so() {
        let profile = Profile::new("Work");
        let machine = machine();
        let context = ExecutionContext::new(&profile, None, &machine);
        let result = Run::new(true).execute(&parameters(), &context);
        assert_eq!(
            result.code.as_deref(),
            Some(deckpilot_core::terminal::codes::UNAVAILABLE)
        );
    }
}
