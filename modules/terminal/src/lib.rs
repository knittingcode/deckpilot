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
//! - Or the program and its arguments are one `command` list (`argv`): its
//!   first item is the program, the rest its arguments, typically a project
//!   variable (`{{ projects.current.command }}`), whose values are
//!   machine-local, so an imported profile cannot name a program this way
//!   either. Whatever names the program, the agent's checks apply to the
//!   file it resolves to: the allow-list, the programs that never run, the
//!   audit (the program only, never an argument).
//! - A value from a variable, a template or another node never goes into a
//!   shell or a program that runs any program it is given
//!   ([`codes::SHELL_INTERPOLATION`]): only what the user wrote there as it
//!   is does.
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
    /// A value from a variable, a template or another node would go into a
    /// shell or a program that runs any program it is given.
    pub const SHELL_INTERPOLATION: &str = "terminal-shell-interpolation";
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
        let program = parameter(
            "program",
            "Program",
            ParameterKind::Resource { kind: None },
            "A resource bound to an absolute path or a program name on PATH. Leave empty \
             when Command names the program.",
        );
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
                    parameter(
                        "command",
                        "Command",
                        ParameterKind::Lines {
                            item_label: Some("Item".into()),
                            max_items: Some(support::MAX_ARGUMENTS),
                            max_length: Some(support::MAX_ARGUMENT_CHARS),
                        },
                        "The program, then its arguments, one per line (for example a \
                         project's command, {{ projects.current.command }}); instead of \
                         Program and Arguments. The program is an absolute path or a name \
                         on PATH and must be allowed in the Terminal settings.",
                    ),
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
        let given = |key: &str| parameters.text(key).is_some_and(|t| !t.trim().is_empty());
        let (value, program, args, interpolated) = if given("command") {
            if parameters.resource("program").is_some() || given("arguments") {
                return Err(ActionResult::error(
                    deckpilot_module_system::codes::INVALID_ARGUMENTS,
                    "set either Command or Program with Arguments, not both",
                ));
            }
            let (named, program, args) = support::command(parameters.text("command"))?;
            (named, program, args, interpolated(context, "command"))
        } else {
            let value = support::resolve(context, parameters.resource("program"), None, "program")?;
            let program = support::program(&value)?;
            let args = support::arguments(parameters.text("arguments"))?;
            let interpolated = given("arguments") && interpolated(context, "arguments");
            (value, program, args, interpolated)
        };
        if interpolated && support::runs_what_it_is_given(&value, &program) {
            return Err(ActionResult::error(
                codes::SHELL_INTERPOLATION,
                format!(
                    "{} runs what it is given, so values from variables, templates or other \
                     steps are not passed to it; write its arguments as they are, or run the \
                     program itself",
                    program.display()
                ),
            ));
        }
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

/// Whether the parameter `key` came from a variable, a template or another
/// node rather than as the user wrote it (or its default). Unknown counts
/// as such: only what is known to be written as it is passes.
fn interpolated(context: &ExecutionContext<'_>, key: &str) -> bool {
    use deckpilot_core::resolution::Provenance;
    !matches!(
        context.provenance().and_then(|p| p.get(key)),
        Some(Provenance::Literal | Provenance::Default)
    )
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
    use deckpilot_core::resolution::{Provenance, Provenances};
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

    impl Recorded {
        fn runs(&self) -> Vec<TerminalRun> {
            self.0.lock().unwrap().clone()
        }
    }

    /// A program named `bonprix` in a folder of its own (never run: the
    /// launcher only records), and the platform's shell.
    struct Programs {
        _dir: tempfile::TempDir,
        bonprix: PathBuf,
        shell: String,
    }

    fn programs() -> Programs {
        let dir = tempfile::tempdir().unwrap();
        let bonprix = dir.path().join("bonprix");
        std::fs::write(&bonprix, "#!/bin/sh\n").unwrap();
        let shell = if cfg!(windows) {
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into())
        } else {
            "/bin/sh".into()
        };
        Programs {
            _dir: dir,
            bonprix,
            shell,
        }
    }

    fn machine(program: &str) -> MachineConfig {
        let mut machine = MachineConfig::new(Os::current());
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("bonprix").unwrap(),
            kind: ResourceKind::Other,
            value: program.into(),
        });
        machine
    }

    fn bound(arguments: &str) -> ActionParameters {
        ActionParameters::new()
            .with(
                "program",
                ParameterValue::Resource(ResourceRef::Fixed {
                    key: ResourceKey::new("bonprix").unwrap(),
                }),
            )
            .with("arguments", ParameterValue::Text(arguments.into()))
            .with("title", ParameterValue::Text("Bonprix".into()))
    }

    /// `terminal.run` with `command` as the core hands it over once
    /// resolved: an `argv` value fills a one-item-per-line parameter.
    fn command(items: &[&str]) -> ActionParameters {
        ActionParameters::new().with("command", ParameterValue::Text(items.join("\n")))
    }

    fn from(key: &str, provenance: Provenance) -> Provenances {
        Provenances::from_entries([(key.to_owned(), provenance)])
    }

    #[test]
    fn a_session_starts_only_when_allowed_on_this_computer() {
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let launcher = Recorded::default();
        let literal = from("arguments", Provenance::Literal);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&literal);

        let refused = Run::new(false).execute(&bound("start\n--stage test"), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::SESSIONS_DISABLED));
        assert_eq!(launcher.runs(), Vec::new());

        let started = Run::new(true).execute(&bound("start\n--stage test"), &context);
        assert!(started.is_success(), "{started:?}");
        assert_eq!(started.data.get("session").map(String::as_str), Some("1"));
        let runs = launcher.runs();
        assert_eq!(runs[0].program, p.bonprix);
        assert_eq!(runs[0].args, ["start", "--stage test"]);
        assert_eq!(runs[0].title.as_deref(), Some("Bonprix"));
        assert_eq!(runs[0].cwd, None);
    }

    /// OD-3: FRG's `{{ projects.current.command }}` is the argv
    /// `["bonprix", "start", "--frg"]`: the program is its first item, the
    /// arguments the rest, each as it is.
    #[test]
    fn frg_s_command_runs_its_program_with_its_arguments() {
        let p = programs();
        let profile = Profile::new("Work");
        let machine = MachineConfig::new(Os::current());
        let launcher = Recorded::default();
        let reference = from("command", Provenance::Reference);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&reference);
        let bonprix = p.bonprix.to_string_lossy().into_owned();

        let started = Run::new(true).execute(&command(&[&bonprix, "start", "--frg"]), &context);
        assert!(started.is_success(), "{started:?}");
        assert_eq!(started.message, "bonprix runs in terminal session 1");
        let runs = launcher.runs();
        assert_eq!(runs[0].program, p.bonprix);
        assert_eq!(runs[0].args, ["start", "--frg"]);
        // An item with a space stays one argument.
        let started = Run::new(true).execute(&command(&[&bonprix, "--name", "A B"]), &context);
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[1].args, ["--name", "A B"]);

        // Never without the user's allowing keys to start sessions.
        let refused = Run::new(false).execute(&command(&[&bonprix, "start", "--frg"]), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::SESSIONS_DISABLED));
        assert_eq!(launcher.runs().len(), 2);
    }

    #[test]
    fn command_and_program_are_one_or_the_other() {
        let p = programs();
        let profile = Profile::new("Work");
        let bonprix = p.bonprix.to_string_lossy().into_owned();
        let machine = machine(&bonprix);
        let launcher = Recorded::default();
        let context = ExecutionContext::new(&profile, None, &machine).with_terminals(&launcher);
        let both = bound("").with("command", ParameterValue::Text(format!("{bonprix}\nstart")));
        let refused = Run::new(true).execute(&both, &context);
        assert_eq!(
            refused.code.as_deref(),
            Some("invalid-arguments"),
            "{refused:?}"
        );
        let with_arguments =
            command(&[&bonprix]).with("arguments", ParameterValue::Text("x".into()));
        let refused = Run::new(true).execute(&with_arguments, &context);
        assert_eq!(
            refused.code.as_deref(),
            Some("invalid-arguments"),
            "{refused:?}"
        );
        // A relative program, or none at all.
        let refused = Run::new(true).execute(&command(&["bin/bonprix", "start"]), &context);
        assert_eq!(refused.code.as_deref(), Some("invalid-path"), "{refused:?}");
        let refused = Run::new(true).execute(&ActionParameters::new(), &context);
        assert_eq!(
            refused.code.as_deref(),
            Some("invalid-parameters"),
            "{refused:?}"
        );
        assert_eq!(launcher.runs(), Vec::new());
    }

    /// Criterion 11 (module side): a value from a variable, a template or
    /// another node never reaches a shell or a program that runs what it is
    /// given, whichever parameter carries it; only what the user wrote as
    /// it is does. Unknown provenance counts as interpolated.
    #[test]
    fn interpolated_values_never_reach_a_shell() {
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.shell);
        let launcher = Recorded::default();
        let run = |parameters: &ActionParameters, provenance: Option<&Provenances>| {
            let context = ExecutionContext::new(&profile, None, &machine).with_terminals(&launcher);
            let context = match provenance {
                Some(provenance) => context.with_provenance(provenance),
                None => context,
            };
            Run::new(true).execute(parameters, &context)
        };
        let shell_command = command(&[&p.shell, "-c", "echo hi"]);
        for provenance in [
            Provenance::Reference,
            Provenance::Template,
            Provenance::Mapped,
        ] {
            let refused = run(&shell_command, Some(&from("command", provenance)));
            assert_eq!(
                refused.code.as_deref(),
                Some(codes::SHELL_INTERPOLATION),
                "{provenance:?} {refused:?}"
            );
            let refused = run(&bound("-c\necho hi"), Some(&from("arguments", provenance)));
            assert_eq!(
                refused.code.as_deref(),
                Some(codes::SHELL_INTERPOLATION),
                "{provenance:?} {refused:?}"
            );
        }
        let refused = run(&shell_command, None);
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        assert_eq!(launcher.runs(), Vec::new(), "nothing started");

        // Written as it is: the user's own choice, as before.
        let literal = run(&shell_command, Some(&from("command", Provenance::Literal)));
        assert!(literal.is_success(), "{literal:?}");
        let literal = run(
            &bound("-c\necho hi"),
            Some(&from("arguments", Provenance::Literal)),
        );
        assert!(literal.is_success(), "{literal:?}");
        // A shell with no arguments at all is not fed anything.
        let bare = run(&bound(""), None);
        assert!(bare.is_success(), "{bare:?}");
        assert_eq!(launcher.runs().len(), 3);
    }

    #[test]
    fn without_a_launcher_the_action_says_so() {
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let literal = from("arguments", Provenance::Literal);
        let context = ExecutionContext::new(&profile, None, &machine).with_provenance(&literal);
        let result = Run::new(true).execute(&bound("start"), &context);
        assert_eq!(
            result.code.as_deref(),
            Some(deckpilot_core::terminal::codes::UNAVAILABLE)
        );
    }
}
