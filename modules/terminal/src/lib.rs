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
//! - The Program is chosen one of three ways, told by the type of its
//!   saved value (`docs/terminal.md`, "Program modes"): a *System
//!   program* written in the action (an absolute path or a name on `PATH`,
//!   saved as text), the resource the *active project* assigns to a role,
//!   or a *fixed resource* bound on this computer. Whichever it is, only an
//!   executable the user allowed on this computer runs (below), so an
//!   imported profile that names a program runs nothing the user did not
//!   allow. Arguments are a list and nothing goes through a shell unless
//!   the user chose a shell as the program.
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
//!   is does. The one exception is the user's own, on this computer: a
//!   shell they listed in [`VARIABLE_SHELLS`] (and in
//!   [`ALLOWED_EXECUTABLES`]), chosen as the Program, may receive values of
//!   variables as its Arguments, each value a whole argument by itself
//!   ([`VariableShells`]).
//! - Text the user wrote that holds a well-formed reference
//!   (`{{ projects.current.start_command }}` saved as plain text) never
//!   reaches a program as it is ([`codes::LITERAL_REFERENCE`]), and a value
//!   of a sensitive variable never reaches one at all
//!   ([`codes::SENSITIVE_VALUE`]).
//! - Keys start sessions only once the user allowed it on this computer
//!   ([`ALLOW_SESSIONS`], never exported or imported).
//! - The agent applies its own rules on top (the environment, batch files
//!   on Windows, the number of sessions).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use deckpilot_core::graph::{ActionEffect, NodeSpec};
use deckpilot_core::key_effects;
use deckpilot_core::terminal::{TerminalFeedback, TerminalHandoff, TerminalRun, TerminalStatus};
use deckpilot_core::{
    ActionHandler, ActionParameters, ActionResult, ActionType, ActionTypeId, Capability,
    ExecutionContext, FeatureModule, ModuleId, ModuleManifest, ModulePage, Os, ParameterKind,
    ParameterSpec, ParameterValue, Portability, ResourceKind, SettingScope,
};
use deckpilot_module_system::support;

pub const MODULE_ID: &str = "terminal";

/// **The switch for terminal sessions on Windows: off.** Sessions on
/// Windows (ConPTY) are verified by the Windows CI only; a stable release
/// may not enable them on CI evidence alone. Turning them on is this one
/// line, `false` to `true`, and only after the owner's checks on a
/// physical Windows 11 computer have passed (docs/release-validation.md
/// §4f, docs/terminal.md "Windows"). It is a constant on purpose: no
/// setting, environment variable or command-line option turns sessions on
/// in a shipped build.
pub const WINDOWS_SESSIONS_RELEASED: bool = false;

/// Whether terminal sessions run on Windows: [`WINDOWS_SESSIONS_RELEASED`],
/// or a debug build with the test-only `windows-terminal-sessions-tests`
/// feature (the Windows CI's ConPTY tests). While it is `false`, the
/// module is not supported on Windows and the agent refuses every session
/// there, from the app, from keys and from workflows, as 0.19.1 did. It
/// has no effect on macOS and Linux.
pub const WINDOWS_SESSIONS: bool = WINDOWS_SESSIONS_RELEASED
    || cfg!(all(
        feature = "windows-terminal-sessions-tests",
        debug_assertions
    ));

// The test feature never reaches an optimized (release) build.
#[cfg(all(feature = "windows-terminal-sessions-tests", not(debug_assertions)))]
compile_error!(
    "`windows-terminal-sessions-tests` is for debug test builds only; Windows terminal \
     sessions are enabled by `WINDOWS_SESSIONS_RELEASED` after the §4f checks"
);
/// Module setting: keys may start terminal sessions on this computer.
pub const ALLOW_SESSIONS: &str = "allowSessions";
/// Module setting: the executables terminal sessions may run on this
/// computer, one absolute path per line; empty by default. It applies to
/// sessions the app starts too; adding one is the user's consent.
pub const ALLOWED_EXECUTABLES: &str = "executableAllowList";
/// Most allowed executables.
pub const MAX_ALLOWED_EXECUTABLES: usize = 64;
/// Module setting: the shells (or other programs that run what they are
/// given) that may receive values of variables as their arguments on this
/// computer, one absolute path per line; empty by default. Only those also
/// in [`ALLOWED_EXECUTABLES`] count. Adding one is the user's explicit
/// choice, with a warning (Settings › Modules › Terminal).
pub const VARIABLE_SHELLS: &str = "variableShellAllowList";
/// Most shells that may receive values of variables.
pub const MAX_VARIABLE_SHELLS: usize = 16;
/// `terminal.run`.
pub const RUN: &str = "terminal.run";
/// The Terminals page of the app.
pub const PAGE_ID: &str = "terminals";
/// Longest session title, in characters.
pub const MAX_TITLE: usize = 80;
/// `terminal.run`'s parameter: whether a workflow waits for the program
/// ([`COMPLETION_WAIT`]) or only starts it ([`COMPLETION_LAUNCH`], also
/// when the parameter is absent, as in every action saved before it
/// existed).
pub const COMPLETION: &str = "completion";
/// Start the session and go on (the default).
pub const COMPLETION_LAUNCH: &str = "launch";
/// In a workflow, wait until the program ends; its result decides the
/// node. A key never waits.
pub const COMPLETION_WAIT: &str = "wait";

/// `terminal.run`'s parameter: show the session's state on the key that
/// started it, with the effects of the key appearance profile it names
/// (`builtin:terminal-status` in this version; `docs/key-effects.md`).
/// Absent (every action saved before it existed, and every new action
/// until the user turns it on) is off: the key keeps its own look.
pub const KEY_FEEDBACK: &str = "keyFeedback";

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
    /// Text saved as it is holds a well-formed reference
    /// (`{{ projects.current.start_command }}`): it would reach the program
    /// with its braces. Saved as a variable it resolves.
    pub const LITERAL_REFERENCE: &str = "terminal-literal-reference";
    /// A value of a sensitive variable would become part of the program,
    /// its arguments or its working folder.
    pub const SENSITIVE_VALUE: &str = "terminal-sensitive-value";
    /// A variable passed to a shell is empty: its argument would vanish
    /// and the next one take its place.
    pub const EMPTY_VALUE: &str = "terminal-empty-value";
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
                // Not on Windows while sessions are off there
                // ([`WINDOWS_SESSIONS`]): the module is unsupported, so
                // the app shows it as unavailable.
                platforms: if WINDOWS_SESSIONS {
                    Vec::new()
                } else {
                    vec![Os::MacOs, Os::Linux]
                },
                pages: vec![ModulePage {
                    id: PAGE_ID.into(),
                    title: "Terminals".into(),
                    icon: "terminal".into(),
                    order: 30,
                }],
                // Key effects: the key that started a session may show its
                // state (`keyFeedback`).
                capabilities: vec![
                    Capability::MachineResources,
                    Capability::ProcessExecution,
                    Capability::KeyEffects,
                ],
                config: vec![
                    ParameterSpec {
                        key: ALLOW_SESSIONS.into(),
                        label: "Allow keys to start terminal sessions".into(),
                        description: Some(
                            "Lets “Run in terminal” start the allowed programs on this computer. \
                         Off by default; never exported or imported."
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
                    ParameterSpec {
                        key: VARIABLE_SHELLS.into(),
                        label: "Shells that may receive values from variables".into(),
                        description: Some(
                            "Off by default. A shell listed here (and in Allowed executables), \
                         chosen as the Program, runs the values of variables it is given as \
                         Arguments as commands, such as a project's start command: whoever \
                         can change those values can run anything as you. Each value is \
                         passed as one whole argument. On Windows, cmd.exe and PowerShell never \
                         receive values (they read their whole command line again by their own \
                         rules). One absolute path per line; never exported or imported."
                                .into(),
                        ),
                        kind: ParameterKind::Lines {
                            item_label: Some("Shell".into()),
                            max_items: Some(MAX_VARIABLE_SHELLS),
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
                        (VARIABLE_SHELLS.to_owned(), SettingScope::MachineSpecific),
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
        vec![Box::new(
            Run::new(allowed).with_variable_shells(VariableShells::from_config(config)),
        )]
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

/// The shells the user allowed to receive values of variables
/// ([`VARIABLE_SHELLS`]): only those also among the allowed executables
/// ([`ALLOWED_EXECUTABLES`]), compared as the files they are, so a link or
/// another spelling of a path is the file it points to.
#[derive(Debug, Clone, Default)]
pub struct VariableShells {
    shells: Vec<PathBuf>,
    executables: Vec<PathBuf>,
}

/// Absolute paths, one per line; anything else is ignored.
fn absolute_lines(text: Option<&str>) -> Vec<PathBuf> {
    text.unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect()
}

fn file_of(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `program` (by the path given or the file it is) is a Windows
/// shell that reads its whole command line again by rules of its own:
/// `cmd.exe` acts on `&`, `|`, `<`, `>`, `^` and `%` whatever the quoting,
/// and Windows PowerShell and PowerShell join their arguments into one
/// script. On Windows a program gets one command line, not an `argv`, so a
/// value given to these would not stay one argument: they never receive
/// values of variables there, opted in or not.
pub fn reparses_its_command_line(program: &Path) -> bool {
    [program.to_path_buf(), file_of(program)]
        .iter()
        .any(|path| {
            let text = path.to_string_lossy().to_ascii_lowercase();
            let name = text.rsplit(['/', '\\']).next().unwrap_or(&text);
            let name = name.strip_suffix(".exe").unwrap_or(name);
            matches!(name, "cmd" | "powershell" | "pwsh" | "powershell_ise")
        })
}

/// The module settings with every shell that may receive values of
/// variables but is no longer an allowed executable removed from
/// [`VARIABLE_SHELLS`], compared as the files they are. Every write of the
/// settings goes through it, so allowing an executable again (for example
/// through a run's consent) never restores the choice silently.
pub fn without_unlisted_shells(config: &ActionParameters) -> ActionParameters {
    let Some(text) = config.text(VARIABLE_SHELLS) else {
        return config.clone();
    };
    let executables: Vec<PathBuf> = absolute_lines(config.text(ALLOWED_EXECUTABLES))
        .iter()
        .map(|path| file_of(path))
        .collect();
    let kept: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let path = Path::new(line);
            path.is_absolute() && executables.contains(&file_of(path))
        })
        .collect();
    if kept.is_empty() {
        let mut pruned = ActionParameters::new();
        for (key, value) in config.iter() {
            if key != VARIABLE_SHELLS {
                pruned = pruned.with(key.clone(), value.clone());
            }
        }
        return pruned;
    }
    config
        .clone()
        .with(VARIABLE_SHELLS, ParameterValue::Text(kept.join("\n")))
}

impl VariableShells {
    /// From the module's settings.
    pub fn from_config(config: &ActionParameters) -> Self {
        Self::new(
            absolute_lines(config.text(VARIABLE_SHELLS)),
            absolute_lines(config.text(ALLOWED_EXECUTABLES)),
        )
    }

    pub fn new(shells: Vec<PathBuf>, executables: Vec<PathBuf>) -> Self {
        Self {
            shells,
            executables,
        }
    }

    /// Whether `program` (the file the Program resolved to) is a shell the
    /// user allowed to receive values of variables: in both lists.
    pub fn allows(&self, program: &Path) -> bool {
        let file = file_of(program);
        let listed = |list: &[PathBuf]| list.iter().any(|entry| file_of(entry) == file);
        listed(&self.shells) && listed(&self.executables)
    }
}

/// `terminal.run`: starts a program (a System program, the active
/// project's resource or a fixed resource: the type of the saved value
/// tells which), with
/// arguments, in a terminal session.
#[derive(Debug)]
pub struct Run {
    definition: ActionType,
    allowed: bool,
    shells: VariableShells,
}

impl Run {
    pub fn new(allowed: bool) -> Self {
        let program = parameter(
            "program",
            "Program",
            ParameterKind::Resource {
                kind: None,
                local_path: true,
            },
            "A system program (an absolute path or a name on PATH), the resource the active \
             project assigns to a role, or a fixed resource bound on this computer. It must \
             be allowed in the Terminal settings. Leave empty when Command names the program.",
        );
        Self {
            definition: ActionType {
                editor_navigation: None,
                title: None,
                id: run_id(),
                name: "Run in terminal".into(),
                description: "Runs a program with arguments, without a shell, in a terminal \
                              session you can type into in DeckPilot. The program must be \
                              allowed in the Terminal settings."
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
                            local_path: true,
                        },
                        "A folder on this computer (an absolute path, or a variable such as a \
                         project repository's path), the folder the active project assigns to \
                         a role, or a fixed folder resource. Your home folder when empty; a \
                         folder that does not exist is an error, never replaced.",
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
                    completion_parameter(),
                    key_feedback_parameter(),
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
                    outputs: deckpilot_core::graph::command::session_result_outputs(),
                    timeout_ms: 15_000,
                    retry_safe: false,
                    idempotent: false,
                    effect: ActionEffect::Modifies,
                    ..NodeSpec::default()
                },
            },
            allowed,
            shells: VariableShells::default(),
        }
    }

    /// The shells that may receive values of variables on this computer.
    #[must_use]
    pub fn with_variable_shells(mut self, shells: VariableShells) -> Self {
        self.shells = shells;
        self
    }

    fn run(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
        feedback: Option<TerminalFeedback>,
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
        // Before anything is resolved to a file: text written as it is
        // that holds a reference, and values of sensitive variables.
        for key in ["command", "arguments"] {
            if !interpolated(context, key)
                && let Some(text) = parameters.text(key)
            {
                literal_reference(key, text)?;
            }
        }
        for key in [
            "command",
            "program",
            "arguments",
            "workingDirectory",
            "title",
        ] {
            if context
                .provenance()
                .and_then(|p| p.interpolation(key))
                .is_some_and(|i| i.sensitive)
            {
                return Err(ActionResult::error(
                    codes::SENSITIVE_VALUE,
                    format!(
                        "{} takes a value of a sensitive variable, which is never passed to a \
                         program; pass it another way, such as the program's own prompt",
                        label(key)
                    ),
                ));
            }
        }
        no_step_output(context)?;
        let given = |key: &str| parameters.text(key).is_some_and(|t| !t.trim().is_empty());
        let from_command = given("command");
        let (value, program, args, interpolated) = if from_command {
            if parameters.get("program").is_some() || given("arguments") {
                return Err(ActionResult::error(
                    deckpilot_module_system::codes::INVALID_ARGUMENTS,
                    "set either Command or Program with Arguments, not both",
                ));
            }
            let (named, program, args) = support::command(parameters.text("command"))?;
            (named, program, args, interpolated(context, "command"))
        } else {
            let value = program_value(parameters, context)?;
            literal_reference("program", &value)?;
            let program = support::program(&value)?;
            let args = support::arguments(parameters.text("arguments"))?;
            let interpolated = given("arguments") && interpolated(context, "arguments");
            (value, program, args, interpolated)
        };
        if interpolated && support::runs_what_it_is_given(&value, &program) {
            self.shell_receives_variables(context, from_command, &program)?;
        }
        let cwd = working_folder(parameters, context)?;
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
        let wait = completion(parameters)?;
        start(
            context,
            &TerminalRun {
                program,
                args,
                cwd,
                title,
                feedback,
            },
            name,
            wait,
        )
    }
}

/// Starts the session: `started` with its id and start time, handed to
/// the workflow to wait for when `wait`; a refusal is a launch failure,
/// never an exit code.
fn start(
    context: &ExecutionContext<'_>,
    run: &TerminalRun,
    name: String,
    wait: bool,
) -> Result<ActionResult, ActionResult> {
    let started_at = deckpilot_core::terminal::now_ms();
    let session = context.start_terminal(run).map_err(|(code, message)| {
        ActionResult::error(code, format!("{name}: {message}"))
            .with_data("status", TerminalStatus::LaunchFailed.as_str())
            .with_data("errorCode", code)
            .with_terminal(TerminalHandoff::LaunchFailed { code: code.into() })
    })?;
    let result = ActionResult::success(format!("{name} runs in terminal session {session}"))
        .with_data("session", session.to_string())
        .with_data("status", TerminalStatus::Started.as_str())
        .with_data("startedAt", started_at.to_string());
    Ok(if wait {
        result.with_terminal(TerminalHandoff::Await {
            session,
            program: name,
            started_at,
        })
    } else {
        result
    })
}

/// `terminal.run`'s [`KEY_FEEDBACK`] parameter: optional, no default, so an
/// action saved without it stays as it was and a new one is off until the
/// user turns it on.
fn key_feedback_parameter() -> ParameterSpec {
    parameter(
        KEY_FEEDBACK,
        "Key appearance during execution",
        ParameterKind::Text {
            multiline: false,
            max_length: Some(key_effects::profile::MAX_PROFILE_ID),
        },
        "Show the program's state on the key that started it, with this key appearance \
         profile: builtin:terminal-status pulses yellow while it runs, then flashes green 5 \
         times on success, red 5 times on failure and grey twice when stopped; the key's own \
         look comes back afterwards. Off when empty. Only a key (or a workflow a key \
         started) has a key to show it on.",
    )
}

/// The text of [`KEY_FEEDBACK`], when it is set.
fn feedback_id(parameters: &ActionParameters) -> Option<&str> {
    parameters
        .text(KEY_FEEDBACK)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The profile [`KEY_FEEDBACK`] names, when it is set: an id that is not
/// one is refused; a profile that no longer exists shows nothing (the
/// program runs as always, no look is invented).
fn feedback_profile(
    parameters: &ActionParameters,
    context: &ExecutionContext<'_>,
) -> Result<Option<key_effects::EffectProfile>, ActionResult> {
    let Some(text) = feedback_id(parameters) else {
        return Ok(None);
    };
    match context.effect_profile(text) {
        Ok(profile) => Ok(Some(profile)),
        Err(key_effects::ProfileLookupError::Unknown(_)) => Ok(None),
        Err(error) => Err(ActionResult::error(error.code(), error.to_string())),
    }
}

/// The key feedback of this run of the action: on the key that started
/// it, if a key did (never another key in its place), when the action
/// asks for it.
fn feedback(
    parameters: &ActionParameters,
    context: &ExecutionContext<'_>,
) -> Result<Option<TerminalFeedback>, ActionResult> {
    // A value of a sensitive variable never names a profile (nor is it
    // repeated in an error).
    if context
        .provenance()
        .and_then(|p| p.interpolation(KEY_FEEDBACK))
        .is_some_and(|i| i.sensitive)
    {
        return Err(ActionResult::error(
            codes::SENSITIVE_VALUE,
            format!(
                "{} takes a value of a sensitive variable, which is never used",
                label(KEY_FEEDBACK)
            ),
        ));
    }
    let profile = feedback_profile(parameters, context)?;
    Ok(profile.and_then(|profile| {
        Some(TerminalFeedback {
            key: context.trigger_key()?,
            profile,
        })
    }))
}

/// The session never started: the key that asked shows the profile's
/// failure effect, owned by this attempt alone (never the run, so it
/// stops nothing of the run's or anyone else's).
fn launch_failed_feedback(context: &ExecutionContext<'_>, feedback: &TerminalFeedback) {
    let Ok(Some(effects)) = context.key_effects() else {
        return;
    };
    let Some(spec) = feedback.profile.spec(key_effects::EffectState::Failed) else {
        return;
    };
    let owner = key_effects::EffectOwner::Execution(deckpilot_core::ExecutionId::new());
    effects.begin(&owner, None);
    // A refusal (limits) leaves the key as it is; the launch failure is
    // reported either way.
    let _ = effects.set(key_effects::EffectRequest {
        owner: owner.clone(),
        target: key_effects::EffectTarget::Key(feedback.key.key_ref()),
        spec: *spec,
        layer: key_effects::EffectLayer::Completion,
        lifetime: key_effects::Lifetime::Scoped,
    });
    effects.end(&owner);
}

/// `terminal.run`'s [`COMPLETION`] parameter: optional, no default, so an
/// action saved without it stays as it was.
fn completion_parameter() -> ParameterSpec {
    parameter(
        COMPLETION,
        "Completion",
        ParameterKind::Choice {
            options: vec![COMPLETION_LAUNCH.into(), COMPLETION_WAIT.into()],
        },
        "launch: start the session and go on (status started). wait: in a workflow, wait \
         until the program ends; exit code 0 succeeds, anything else (another code, a signal, \
         Stop) takes the error path. A key never waits. Launch when empty.",
    )
}

/// Whether the action asks to wait for the program ([`COMPLETION`]);
/// absent is launch.
fn completion(parameters: &ActionParameters) -> Result<bool, ActionResult> {
    match parameters.get(COMPLETION) {
        None => Ok(false),
        Some(ParameterValue::Choice(choice) | ParameterValue::Text(choice)) => {
            match choice.trim() {
                "" | COMPLETION_LAUNCH => Ok(false),
                COMPLETION_WAIT => Ok(true),
                other => Err(ActionResult::error(
                    deckpilot_module_system::codes::INVALID_ARGUMENTS,
                    format!(
                        "Completion is “{COMPLETION_LAUNCH}” or “{COMPLETION_WAIT}”, not “{other}”"
                    ),
                )),
            }
        }
        Some(_) => Err(ActionResult::error(
            deckpilot_module_system::codes::INVALID_ARGUMENTS,
            format!("Completion is “{COMPLETION_LAUNCH}” or “{COMPLETION_WAIT}”"),
        )),
    }
}

/// The program and its folder are the user's choice or a variable's, never
/// another step's output (refused when the action is saved too).
fn no_step_output(context: &ExecutionContext<'_>) -> Result<(), ActionResult> {
    for key in ["program", "workingDirectory"] {
        if context
            .provenance()
            .and_then(|p| p.interpolation(key))
            .is_some_and(|i| i.node_output)
        {
            return Err(ActionResult::error(
                deckpilot_module_system::codes::INVALID_ARGUMENTS,
                format!(
                    "{} takes another step's output, which never names a program or folder; \
                     choose it in the action or use a variable",
                    label(key)
                ),
            ));
        }
    }
    Ok(())
}

/// What the Program names, by its mode, before it is looked up: the text
/// written (System program), or the value the resource is bound to on this
/// computer (no other resource is ever tried in its place).
fn program_value(
    parameters: &ActionParameters,
    context: &ExecutionContext<'_>,
) -> Result<String, ActionResult> {
    match parameters.get("program") {
        Some(ParameterValue::Text(text)) => Ok(text.trim().to_owned()),
        _ => Ok(support::resolve(
            context,
            parameters.resource("program"),
            None,
            "program",
        )?),
    }
}

/// The Working folder: a folder written in the action (an absolute path,
/// or a variable's), or the folder resource; `None` when it is not set
/// (the home folder). One that is set must exist: it is never created, and
/// never replaced by another folder.
fn working_folder(
    parameters: &ActionParameters,
    context: &ExecutionContext<'_>,
) -> Result<Option<PathBuf>, ActionResult> {
    let folder = match parameters.get("workingDirectory") {
        None => return Ok(None),
        Some(ParameterValue::Text(text)) => {
            let folder = text.trim().to_owned();
            if !Path::new(&folder).is_absolute() {
                return Err(ActionResult::error(
                    deckpilot_module_system::codes::INVALID_PATH,
                    format!("the working folder “{folder}” must be an absolute path"),
                ));
            }
            folder
        }
        Some(_) => support::resolve(
            context,
            parameters.resource("workingDirectory"),
            Some(ResourceKind::Directory),
            "working folder",
        )?,
    };
    literal_reference("workingDirectory", &folder)?;
    Ok(Some(support::existing(PathBuf::from(folder), true)?))
}

impl Run {
    /// Whether the shell `program` may receive the interpolated Arguments
    /// of this run: only a shell the user listed in [`VARIABLE_SHELLS`]
    /// (and in [`ALLOWED_EXECUTABLES`]), chosen by the user as the Program
    /// (never named by a variable or a Command), with Arguments from
    /// variables (a reference or a template, never another step's output
    /// or a mapping) in which every value is a whole argument by itself.
    fn shell_receives_variables(
        &self,
        context: &ExecutionContext<'_>,
        from_command: bool,
        program: &Path,
    ) -> Result<(), ActionResult> {
        use deckpilot_core::resolution::Provenance;
        let refused = |why: &str| {
            Err(ActionResult::error(
                codes::SHELL_INTERPOLATION,
                format!("{} runs what it is given, so {why}", program.display()),
            ))
        };
        if from_command {
            return refused(
                "a Command from a variable, a template or another step never names it; choose \
                 it as the Program and write its arguments, or run the program itself",
            );
        }
        if cfg!(windows) && reparses_its_command_line(program) {
            return refused(
                "on Windows it reads its whole command line again by rules of its own (`&`, `|`, \
                 `%`, …), so a value would not stay one argument: values from variables are never \
                 passed to it there, even when it is listed in “Shells that may receive values \
                 from variables”; run the program itself",
            );
        }
        // What no setting changes is said first: the opt-in below is
        // offered only where it can make the run work.
        let provenance = context.provenance();
        let source = |key: &str| provenance.and_then(|p| p.get(key));
        // A Program written in a workflow node is as much the user's own
        // as one written in the action (`Node`, here only).
        if !matches!(
            source("program"),
            Some(Provenance::Literal | Provenance::Node)
        ) {
            return refused(
                "values from variables are passed to it only when it is the Program written in \
                 the action, in a key's own override or in the workflow node itself, never one \
                 named by a variable, a mapping or another step; choose it there, or run the \
                 program itself",
            );
        }
        let from_variables = matches!(
            source("arguments"),
            Some(Provenance::Template | Provenance::Reference)
        );
        let interpolation = provenance.and_then(|p| p.interpolation("arguments"));
        if !matches!(interpolation, Some(i) if from_variables && !i.node_output) {
            return refused(
                "values from other steps, from workflow variables or from a workflow node's \
                 mappings are never passed to it, whatever the settings; write its arguments as \
                 they are, or use only project, shared or system variables in its own Arguments",
            );
        }
        if !self.shells.allows(program) {
            return refused(
                "values from variables are not passed to it unless you allow that: write its \
                 arguments as they are, run the program itself, or add it to “Shells that may \
                 receive values from variables” and “Allowed executables” in Settings → \
                 Modules → Terminal",
            );
        }
        if !interpolation.is_some_and(|i| i.whole_items) {
            return refused(
                "each variable must be an argument of its own, on a line by itself, never joined \
                 with other text or another variable",
            );
        }
        // An empty argument would be dropped and the next one would take
        // its place: `-lc` would run another variable's value.
        if let Some(empty) = interpolation.and_then(|i| i.empty_values.first()) {
            return Err(ActionResult::error(
                codes::EMPTY_VALUE,
                format!(
                    "{{{{ {empty} }}}} is empty here, and an empty argument would be dropped so \
                     that the next one took its place in {}; give it a value for this project \
                     (Projects › Variables) or remove it from the Arguments",
                    program.display()
                ),
            ));
        }
        Ok(())
    }
}

/// How the parameter `key` is called in the editor.
fn label(key: &str) -> &'static str {
    match key {
        "command" => "Command",
        "program" => "Program",
        "arguments" => "Arguments",
        "workingDirectory" => "Working folder",
        KEY_FEEDBACK => "Key appearance during execution",
        _ => "Session title",
    }
}

/// Refuses text of `key` written as it is that holds a well-formed
/// reference: it would reach the program with its braces
/// (`{{ projects.current.start_command }}`). Saved as a variable (the
/// editor's “Use as variables”), it resolves.
fn literal_reference(key: &str, text: &str) -> Result<(), ActionResult> {
    let Some(reference) = deckpilot_core::variables::written_references(text)
        .into_iter()
        .next()
    else {
        return Ok(());
    };
    Err(ActionResult::error(
        codes::LITERAL_REFERENCE,
        format!(
            "{} holds {{{{ {reference} }}}} as plain text, which would reach the program with \
             its braces; open the action and choose “Use as variables” to save it as a \
             variable, then run it again",
            label(key)
        ),
    ))
}

/// Whether the parameter `key` came from a variable, a template or another
/// node rather than as the user wrote it in the action, a key's override or
/// the workflow node itself (or its default). Unknown counts
/// as such: only what is known to be written as it is passes.
fn interpolated(context: &ExecutionContext<'_>, key: &str) -> bool {
    use deckpilot_core::resolution::Provenance;
    !matches!(
        context.provenance().and_then(|p| p.get(key)),
        Some(Provenance::Literal | Provenance::Node | Provenance::Default)
    )
}

impl ActionHandler for Run {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn validate(&self, parameters: &ActionParameters) -> Vec<deckpilot_core::ParameterError> {
        match feedback_id(parameters).and_then(key_effects::profile_id_problem) {
            None => Vec::new(),
            Some(problem) => vec![deckpilot_core::ParameterError::Invalid {
                key: KEY_FEEDBACK.into(),
                reason: problem.to_string(),
            }],
        }
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        // Whatever refused it, no session started: a launch failure with
        // its code, never an exit code.
        let outcome = feedback(parameters, context).and_then(|feedback| {
            self.run(parameters, context, feedback.clone())
                .inspect_err(|_| {
                    if let Some(feedback) = &feedback {
                        launch_failed_feedback(context, feedback);
                    }
                })
        });
        outcome.unwrap_or_else(|failure| {
            if failure.terminal.is_some() {
                return failure;
            }
            let code = failure
                .code
                .clone()
                .unwrap_or_else(|| deckpilot_core::terminal::codes::START_FAILED.to_owned());
            failure
                .with_data("status", TerminalStatus::LaunchFailed.as_str())
                .with_data("errorCode", code.clone())
                .with_terminal(TerminalHandoff::LaunchFailed { code })
        })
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
        /// A shell that takes its arguments as they are: `/bin/sh`, on
        /// Windows a `bash.exe` of its own (never run).
        posix_shell: String,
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
        let posix_shell = if cfg!(windows) {
            let bash = dir.path().join("bash.exe");
            std::fs::write(&bash, "").unwrap();
            bash.to_string_lossy().into_owned()
        } else {
            "/bin/sh".into()
        };
        Programs {
            _dir: dir,
            bonprix,
            shell,
            posix_shell,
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

    /// The reported 0.19.0 failure: `{{ projects.current.start_command }}`
    /// saved as plain text reached bash with its braces (`{{: command not
    /// found`). Text written as it is that holds a well-formed reference is
    /// refused before anything starts; other braces pass as they are.
    #[test]
    fn a_reference_saved_as_plain_text_never_reaches_a_program() {
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let launcher = Recorded::default();
        let literal = from("arguments", Provenance::Literal);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&literal);
        let refused = Run::new(true).execute(
            &bound("-lc\n{{ projects.current.start_command }}"),
            &context,
        );
        assert_eq!(
            refused.code.as_deref(),
            Some(codes::LITERAL_REFERENCE),
            "{refused:?}"
        );
        assert!(
            refused
                .message
                .contains("{{ projects.current.start_command }}"),
            "{refused:?}"
        );
        assert!(refused.message.contains("Use as variables"), "{refused:?}");
        // A command written as it is, likewise.
        let literal = from("command", Provenance::Literal);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&literal);
        let bonprix = p.bonprix.to_string_lossy().into_owned();
        let refused =
            Run::new(true).execute(&command(&[&bonprix, "{{ shared.team.name }}"]), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::LITERAL_REFERENCE));
        assert_eq!(launcher.runs(), Vec::new(), "nothing started");
        // Braces that are no reference stay the user's text.
        let started = Run::new(true).execute(
            &command(&[&bonprix, "{{ not a reference }}", "{{", "a}}b"]),
            &context,
        );
        assert!(started.is_success(), "{started:?}");
        assert_eq!(
            launcher.runs()[0].args,
            ["{{ not a reference }}", "{{", "a}}b"]
        );
    }

    /// A value of a sensitive variable is never passed to a program,
    /// whichever parameter takes it.
    #[test]
    fn a_sensitive_value_never_reaches_a_program() {
        use deckpilot_core::resolution::Interpolation;
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let launcher = Recorded::default();
        let sensitive = Interpolation {
            sensitive: true,
            whole_items: true,
            ..Interpolation::default()
        };
        let provenance =
            from("arguments", Provenance::Template).with_interpolation("arguments", sensitive);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&provenance);
        let refused = Run::new(true).execute(&bound("start\nhunter2"), &context);
        assert_eq!(
            refused.code.as_deref(),
            Some(codes::SENSITIVE_VALUE),
            "{refused:?}"
        );
        assert!(!refused.message.contains("hunter2"), "{refused:?}");
        assert_eq!(launcher.runs(), Vec::new());
    }

    /// How Settings › Modules › Terminal names [`VARIABLE_SHELLS`].
    const SHELLS_SETTING: &str = "Shells that may receive values from variables";

    /// A refusal offers the opt-in only where it can make the run work:
    /// never for a Program that a variable, a mapping or another step named,
    /// nor for Arguments from another step or a node's mapping, which no
    /// setting lets through (QA 2026-12, W4/W5: the remedy the first
    /// message gave led to a second refusal). Each message says why, never
    /// the internal key of the setting.
    #[test]
    fn a_refusal_offers_the_opt_in_only_where_it_can_work() {
        use deckpilot_core::resolution::Interpolation;
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.posix_shell);
        let launcher = Recorded::default();
        let whole = Interpolation {
            whole_items: true,
            ..Interpolation::default()
        };
        let refusal =
            |program: Provenance, arguments: Provenance, interpolation: &Interpolation| {
                let provenance = Provenances::from_entries([
                    ("program".to_owned(), program),
                    ("arguments".to_owned(), arguments),
                ])
                .with_interpolation("arguments", interpolation.clone());
                let context = ExecutionContext::new(&profile, None, &machine)
                    .with_terminals(&launcher)
                    .with_provenance(&provenance);
                let refused = Run::new(true).execute(&bound("-lc\nbonprix start --plg"), &context);
                assert_eq!(
                    refused.code.as_deref(),
                    Some(codes::SHELL_INTERPOLATION),
                    "{refused:?}"
                );
                assert!(!refused.message.contains(VARIABLE_SHELLS), "{refused:?}");
                refused.message
            };
        let message = refusal(Provenance::Literal, Provenance::Template, &whole);
        assert!(message.contains(SHELLS_SETTING), "{message}");
        let output = Interpolation {
            node_output: true,
            ..whole.clone()
        };
        for (program, arguments, interpolation, why) in [
            (
                Provenance::Mapped,
                Provenance::Template,
                &whole,
                "never one named by",
            ),
            (
                Provenance::Reference,
                Provenance::Template,
                &whole,
                "never one named by",
            ),
            (
                Provenance::Literal,
                Provenance::Mapped,
                &whole,
                "whatever the settings",
            ),
            (
                Provenance::Literal,
                Provenance::Template,
                &output,
                "whatever the settings",
            ),
        ] {
            let message = refusal(program, arguments, interpolation);
            assert!(
                !message.contains(SHELLS_SETTING),
                "{program:?} {arguments:?}: {message}"
            );
            assert!(
                message.contains(why),
                "{program:?} {arguments:?}: {message}"
            );
        }
        assert_eq!(launcher.runs(), Vec::new());
    }

    /// The explicit opt-in: a shell the user listed in both the allowed
    /// executables and the shells that may receive values of variables,
    /// chosen as the Program, receives Arguments from variables, each a
    /// whole argument, exactly as resolved. Anything else is refused as
    /// before, with a message that names the setting.
    #[test]
    fn a_listed_shell_receives_values_of_variables_as_whole_arguments() {
        use deckpilot_core::resolution::Interpolation;
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.posix_shell);
        let launcher = Recorded::default();
        let shell = PathBuf::from(&p.posix_shell);
        let whole = Interpolation {
            whole_items: true,
            ..Interpolation::default()
        };
        let provenance = |arguments: Provenance, interpolation: Interpolation| {
            Provenances::from_entries([
                ("program".to_owned(), Provenance::Literal),
                ("arguments".to_owned(), arguments),
            ])
            .with_interpolation("arguments", interpolation)
        };
        let run = |run: &Run, provenance: &Provenances| {
            let context = ExecutionContext::new(&profile, None, &machine)
                .with_terminals(&launcher)
                .with_provenance(provenance);
            run.execute(&bound("-lc\nbonprix start --plg"), &context)
        };
        let template = provenance(Provenance::Template, whole.clone());

        // Not listed: refused, naming the setting as Settings shows it.
        let refused = run(&Run::new(true), &template);
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        assert!(refused.message.contains(SHELLS_SETTING), "{refused:?}");
        assert!(!refused.message.contains(VARIABLE_SHELLS), "{refused:?}");
        // Listed as a shell but not as an allowed executable: refused.
        let only_shell = Run::new(true)
            .with_variable_shells(VariableShells::new(vec![shell.clone()], Vec::new()));
        let refused = run(&only_shell, &template);
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        assert_eq!(launcher.runs(), Vec::new());

        let opted = Run::new(true).with_variable_shells(VariableShells::new(
            vec![shell.clone()],
            vec![shell.clone()],
        ));
        let started = run(&opted, &template);
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[0].args, ["-lc", "bonprix start --plg"]);
        let started = run(&opted, &provenance(Provenance::Reference, whole.clone()));
        assert!(started.is_success(), "{started:?}");

        // Never a value joined with other text, another step's output, a
        // mapping, or unknown provenance.
        for (arguments, interpolation) in [
            (
                Provenance::Template,
                Interpolation {
                    whole_items: false,
                    ..whole.clone()
                },
            ),
            (
                Provenance::Template,
                Interpolation {
                    node_output: true,
                    ..whole.clone()
                },
            ),
            (Provenance::Mapped, whole.clone()),
        ] {
            let refused = run(&opted, &provenance(arguments, interpolation.clone()));
            assert_eq!(
                refused.code.as_deref(),
                Some(codes::SHELL_INTERPOLATION),
                "{arguments:?} {interpolation:?} {refused:?}"
            );
        }
        let context = ExecutionContext::new(&profile, None, &machine).with_terminals(&launcher);
        let refused = opted.execute(&bound("-lc\nx"), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        // A Program named by a variable, or a Command, never.
        let from_variable = Provenances::from_entries([
            ("program".to_owned(), Provenance::Reference),
            ("arguments".to_owned(), Provenance::Template),
        ])
        .with_interpolation("arguments", whole.clone());
        let refused = run(&opted, &from_variable);
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        let commanded =
            from("command", Provenance::Reference).with_interpolation("command", whole.clone());
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&commanded);
        let refused = opted.execute(&command(&[&p.posix_shell, "-c", "echo hi"]), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        assert_eq!(launcher.runs().len(), 2);
    }

    /// On Windows a program gets one command line: cmd.exe and PowerShell
    /// read it again by rules of their own, so a value would not stay one
    /// argument (`main&calc`). They never receive values of variables
    /// there, even when listed in both settings.
    #[test]
    fn windows_shells_that_read_their_command_line_again_never_receive_values() {
        use deckpilot_core::resolution::Interpolation;
        for name in [
            "cmd.exe",
            "CMD.EXE",
            r"C:\Windows\System32\cmd.exe",
            "powershell.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "pwsh",
            "pwsh.exe",
        ] {
            assert!(reparses_its_command_line(Path::new(name)), "{name}");
        }
        for name in ["bash.exe", "/bin/sh", "bonprix", "cmdtool.exe"] {
            assert!(!reparses_its_command_line(Path::new(name)), "{name}");
        }
        if !cfg!(windows) {
            return;
        }
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.shell);
        let launcher = Recorded::default();
        let cmd = PathBuf::from(&p.shell);
        let provenance = Provenances::from_entries([
            ("program".to_owned(), Provenance::Literal),
            ("arguments".to_owned(), Provenance::Template),
        ])
        .with_interpolation(
            "arguments",
            Interpolation {
                whole_items: true,
                ..Interpolation::default()
            },
        );
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&provenance);
        let opted =
            Run::new(true).with_variable_shells(VariableShells::new(vec![cmd.clone()], vec![cmd]));
        let refused = opted.execute(&bound("/c\nmytool.exe\nmain&calc"), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        assert!(refused.message.contains("on Windows"), "{refused:?}");
        assert_eq!(launcher.runs(), Vec::new());
    }

    #[test]
    fn the_shells_come_from_the_settings_and_need_both_lists() {
        let p = programs();
        let shell = p.shell.clone();
        let config = ActionParameters::new()
            .with(
                VARIABLE_SHELLS,
                ParameterValue::Text(format!("{shell}\nrelative/sh")),
            )
            .with(ALLOWED_EXECUTABLES, ParameterValue::Text(shell.clone()));
        assert!(VariableShells::from_config(&config).allows(Path::new(&shell)));
        assert!(!VariableShells::from_config(&config).allows(&p.bonprix));
        let config =
            ActionParameters::new().with(VARIABLE_SHELLS, ParameterValue::Text(shell.clone()));
        assert!(!VariableShells::from_config(&config).allows(Path::new(&shell)));
        assert!(!VariableShells::default().allows(Path::new(&shell)));
        let manifest = TerminalModule::new();
        let spec = manifest
            .manifest()
            .config
            .iter()
            .find(|spec| spec.key == VARIABLE_SHELLS)
            .unwrap();
        assert_eq!(spec.default, None, "off by default");
        assert_eq!(
            manifest
                .manifest()
                .portability
                .settings
                .get(VARIABLE_SHELLS),
            Some(&SettingScope::MachineSpecific)
        );
    }

    /// M1: an empty value would vanish from the shell's arguments and the
    /// next one would take its place (`-lc` would run another variable).
    /// Refused before anything starts, naming the variable.
    #[test]
    fn an_empty_value_never_shifts_a_shell_s_arguments() {
        use deckpilot_core::resolution::Interpolation;
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.posix_shell);
        let launcher = Recorded::default();
        let shell = PathBuf::from(&p.posix_shell);
        let opted = Run::new(true)
            .with_variable_shells(VariableShells::new(vec![shell.clone()], vec![shell]));
        let provenance = Provenances::from_entries([
            ("program".to_owned(), Provenance::Literal),
            ("arguments".to_owned(), Provenance::Template),
        ])
        .with_interpolation(
            "arguments",
            Interpolation {
                whole_items: true,
                empty_values: vec!["shared.team.cmd".into()],
                ..Interpolation::default()
            },
        );
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&provenance);
        // What `-lc`, an empty cmd and a name resolve to.
        let refused = opted.execute(&bound("-lc\n\nprofile"), &context);
        assert_eq!(
            refused.code.as_deref(),
            Some(codes::EMPTY_VALUE),
            "{refused:?}"
        );
        assert!(
            refused.message.contains("{{ shared.team.cmd }}"),
            "{refused:?}"
        );
        assert_eq!(launcher.runs(), Vec::new(), "nothing started");
    }

    /// L1: a shell no longer among the allowed executables is dropped from
    /// the shells that may receive values of variables, so allowing it
    /// again never restores that choice.
    #[test]
    fn a_shell_that_is_no_longer_allowed_loses_the_opt_in() {
        let p = programs();
        let shell = p.shell.clone();
        let bonprix = p.bonprix.to_string_lossy().into_owned();
        let config = ActionParameters::new()
            .with(ALLOWED_EXECUTABLES, ParameterValue::Text(bonprix.clone()))
            .with(VARIABLE_SHELLS, ParameterValue::Text(shell.clone()));
        let pruned = without_unlisted_shells(&config);
        assert_eq!(pruned.get(VARIABLE_SHELLS), None);
        assert_eq!(
            pruned.text(ALLOWED_EXECUTABLES),
            Some(bonprix.as_str()),
            "the rest is kept"
        );
        let kept = ActionParameters::new()
            .with(
                ALLOWED_EXECUTABLES,
                ParameterValue::Text(format!("{bonprix}\n{shell}")),
            )
            .with(
                VARIABLE_SHELLS,
                ParameterValue::Text(format!("{shell}\nrelative/sh\n/no/such/shell")),
            );
        assert_eq!(
            without_unlisted_shells(&kept).text(VARIABLE_SHELLS),
            Some(shell.as_str())
        );
        assert_eq!(
            without_unlisted_shells(&ActionParameters::new()),
            ActionParameters::new()
        );
    }

    /// L6: lists are compared as the files they name: a link to the shell
    /// in either list is that shell, and a link elsewhere is not.
    #[cfg(unix)]
    #[test]
    fn links_count_as_the_files_they_point_to() {
        let p = programs();
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("sh-link");
        std::os::unix::fs::symlink(&p.shell, &link).unwrap();
        let shell = PathBuf::from(&p.shell);
        assert!(VariableShells::new(vec![link.clone()], vec![shell.clone()]).allows(&shell));
        assert!(VariableShells::new(vec![shell.clone()], vec![link.clone()]).allows(&link));
        let other = dir.path().join("bonprix-link");
        std::os::unix::fs::symlink(&p.bonprix, &other).unwrap();
        assert!(!VariableShells::new(vec![other.clone()], vec![shell.clone()]).allows(&shell));
        // Pruning compares the same way.
        let config = ActionParameters::new()
            .with(
                ALLOWED_EXECUTABLES,
                ParameterValue::Text(link.to_string_lossy().into_owned()),
            )
            .with(VARIABLE_SHELLS, ParameterValue::Text(p.shell.clone()));
        assert_eq!(
            without_unlisted_shells(&config).text(VARIABLE_SHELLS),
            Some(p.shell.as_str())
        );
    }

    /// Program written as a System program: a path on this computer, saved
    /// as text.
    fn system(program: &str, arguments: &str) -> ActionParameters {
        ActionParameters::new()
            .with("program", ParameterValue::Text(program.into()))
            .with("arguments", ParameterValue::Text(arguments.into()))
    }

    /// The owner's case: System program bash, Arguments `-lc` and the
    /// command line, which reaches bash as exactly one argument; the
    /// program by its path (one with a space too) or by its name on PATH.
    #[cfg(unix)]
    #[test]
    fn a_system_program_runs_as_written_with_whole_arguments() {
        let profile = Profile::new("Work");
        let machine = MachineConfig::new(Os::current());
        let launcher = Recorded::default();
        let literal = Provenances::from_entries([
            ("program".to_owned(), Provenance::Literal),
            ("arguments".to_owned(), Provenance::Literal),
        ]);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&literal);
        let started = Run::new(true).execute(
            &system(
                "/bin/sh",
                "-lc
bonprix start fr --allow-local-cert",
            ),
            &context,
        );
        assert!(started.is_success(), "{started:?}");
        assert_eq!(started.message, "sh runs in terminal session 1");
        let runs = launcher.runs();
        assert_eq!(runs[0].program, PathBuf::from("/bin/sh"));
        assert_eq!(runs[0].args, ["-lc", "bonprix start fr --allow-local-cert"]);
        assert_eq!(runs[0].cwd, None);

        // A path with a space, and a name on PATH.
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("my tools");
        std::fs::create_dir(&tools).unwrap();
        let tool = tools.join("bonprix");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        let started = Run::new(true).execute(
            &system(&format!("  {}  ", tool.display()), "start\nfr"),
            &context,
        );
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[1].program, tool);
        assert_eq!(launcher.runs()[1].args, ["start", "fr"]);
        let started = Run::new(true).execute(&system("sh", ""), &context);
        assert!(started.is_success(), "{started:?}");
        assert!(launcher.runs()[2].program.is_absolute());
        assert_eq!(launcher.runs()[2].args, Vec::<String>::new());
    }

    /// A System program that does not exist, a relative path, or a name
    /// not on PATH: refused before anything starts, saying which.
    #[test]
    fn a_missing_or_relative_system_program_starts_nothing() {
        let profile = Profile::new("Work");
        let machine = MachineConfig::new(Os::current());
        let launcher = Recorded::default();
        let context = ExecutionContext::new(&profile, None, &machine).with_terminals(&launcher);
        let missing = std::env::temp_dir()
            .join("deckpilot-no-such-dir")
            .join("bash");
        for (program, code) in [
            (missing.to_string_lossy().into_owned(), "not-found"),
            ("bin/bash".to_owned(), "invalid-path"),
            ("deckpilot-no-such-program-xyz".to_owned(), "not-found"),
            ("two words".to_owned(), "invalid-path"),
        ] {
            let refused = Run::new(true).execute(&system(&program, ""), &context);
            assert_eq!(
                refused.code.as_deref(),
                Some(code),
                "{program}: {refused:?}"
            );
        }
        // Text that holds a reference, written as it is, is no program.
        let refused = Run::new(true).execute(&system("{{ projects.current.shell }}", ""), &context);
        assert_eq!(refused.code.as_deref(), Some(codes::LITERAL_REFERENCE));
        assert_eq!(launcher.runs(), Vec::new());
    }

    /// Mode B: the resource the active project assigns to the role, as
    /// before; a project without the role, or no active project, fails
    /// and nothing else is tried. Mode C: the fixed resource; an unbound
    /// one fails, nothing replaces it.
    #[test]
    fn project_and_fixed_resources_resolve_as_before_without_fallback() {
        use deckpilot_core::{Project, ProjectKey};
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let launcher = Recorded::default();
        let mut plg = Project::new(ProjectKey::new("PLG").unwrap(), "PLG");
        plg.resources
            .insert("tool".into(), ResourceKey::new("bonprix").unwrap());
        let frg = Project::new(ProjectKey::new("FRG").unwrap(), "FRG");
        let by_role = ActionParameters::new().with(
            "program",
            ParameterValue::Resource(ResourceRef::ProjectRole {
                role: "tool".into(),
            }),
        );
        let run = |project: Option<&Project>, parameters: &ActionParameters| {
            let context =
                ExecutionContext::new(&profile, project, &machine).with_terminals(&launcher);
            Run::new(true).execute(parameters, &context)
        };
        let started = run(Some(&plg), &by_role);
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[0].program, p.bonprix);
        let refused = run(Some(&frg), &by_role);
        assert_eq!(
            refused.code.as_deref(),
            Some("resource-role-missing"),
            "{refused:?}"
        );
        assert!(refused.message.contains("FRG"), "{refused:?}");
        let refused = run(None, &by_role);
        assert_eq!(refused.code.as_deref(), Some("no-active-project"));

        let started = run(None, &bound(""));
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[1].program, p.bonprix);
        let unbound = ActionParameters::new().with(
            "program",
            ParameterValue::Resource(ResourceRef::Fixed {
                key: ResourceKey::new("tools.bash").unwrap(),
            }),
        );
        let refused = run(Some(&plg), &unbound);
        assert_eq!(refused.code.as_deref(), Some("resource-unbound"));
        assert_eq!(launcher.runs().len(), 2);
    }

    /// The three modes are the three types of a saved Program value.
    #[test]
    fn the_definition_takes_all_three_modes() {
        let fixed = ParameterValue::Resource(ResourceRef::Fixed {
            key: ResourceKey::new("tools.bash").unwrap(),
        });
        let role = ParameterValue::Resource(ResourceRef::ProjectRole {
            role: "shell".into(),
        });
        // The definition takes all three, and still a folder resource.
        let run = Run::new(true);
        let normalized = run
            .definition()
            .normalize(
                &ActionParameters::new()
                    .with("program", ParameterValue::Text("/usr/bin/bash".into()))
                    .with(
                        "workingDirectory",
                        ParameterValue::Text("/srv/my projects".into()),
                    ),
            )
            .unwrap();
        assert_eq!(normalized.text("program"), Some("/usr/bin/bash"));
        for program in [fixed, role] {
            assert!(
                run.definition()
                    .normalize(&ActionParameters::new().with("program", program))
                    .is_ok()
            );
        }
        // Never more than one line.
        assert!(
            run.definition()
                .normalize(
                    &ActionParameters::new()
                        .with("program", ParameterValue::Text("/bin/sh\n-c".into()))
                )
                .is_err()
        );
    }

    /// A shell chosen as a System program receives values of variables
    /// only with the explicit opt-in, exactly as one chosen as a resource:
    /// the mode never bypasses it.
    #[cfg(unix)]
    #[test]
    fn a_system_program_shell_needs_the_opt_in_for_variables() {
        use deckpilot_core::resolution::Interpolation;
        let profile = Profile::new("Work");
        let machine = MachineConfig::new(Os::current());
        let launcher = Recorded::default();
        let provenance = |program: Provenance| {
            Provenances::from_entries([
                ("program".to_owned(), program),
                ("arguments".to_owned(), Provenance::Template),
            ])
            .with_interpolation(
                "arguments",
                Interpolation {
                    whole_items: true,
                    ..Interpolation::default()
                },
            )
        };
        let shell = PathBuf::from("/bin/sh");
        let opted = Run::new(true)
            .with_variable_shells(VariableShells::new(vec![shell.clone()], vec![shell]));
        let parameters = system("/bin/sh", "-lc\nbonprix start --plg");
        let run = |run: &Run, provenance: &Provenances| {
            let context = ExecutionContext::new(&profile, None, &machine)
                .with_terminals(&launcher)
                .with_provenance(provenance);
            run.execute(&parameters, &context)
        };
        let refused = run(&Run::new(true), &provenance(Provenance::Literal));
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        // A System program from a template is not the user's own choice.
        let refused = run(&opted, &provenance(Provenance::Template));
        assert_eq!(refused.code.as_deref(), Some(codes::SHELL_INTERPOLATION));
        assert_eq!(launcher.runs(), Vec::new());
        let started = run(&opted, &provenance(Provenance::Literal));
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[0].args, ["-lc", "bonprix start --plg"]);
    }

    /// The Working folder: a folder written as a path (with a space), a
    /// folder resource, or none (the home folder). A relative or missing
    /// folder fails: never created, never replaced by the home folder.
    #[test]
    fn the_working_folder_must_be_an_existing_absolute_folder() {
        let p = programs();
        let profile = Profile::new("Work");
        let mut machine = machine(&p.bonprix.to_string_lossy());
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("my projects");
        std::fs::create_dir(&folder).unwrap();
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("shop.repository").unwrap(),
            kind: ResourceKind::Directory,
            value: folder.to_string_lossy().into_owned(),
        });
        let launcher = Recorded::default();
        let context = ExecutionContext::new(&profile, None, &machine).with_terminals(&launcher);
        let with = |cwd: ParameterValue| bound("start").with("workingDirectory", cwd);
        let started = Run::new(true).execute(
            &with(ParameterValue::Text(folder.to_string_lossy().into_owned())),
            &context,
        );
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[0].cwd.as_deref(), Some(folder.as_path()));
        let started = Run::new(true).execute(
            &with(ParameterValue::Resource(ResourceRef::Fixed {
                key: ResourceKey::new("shop.repository").unwrap(),
            })),
            &context,
        );
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[1].cwd.as_deref(), Some(folder.as_path()));

        let gone = folder.join("not created");
        for (cwd, code) in [
            (gone.to_string_lossy().into_owned(), "not-found"),
            ("projects/www".to_owned(), "invalid-path"),
        ] {
            let refused =
                Run::new(true).execute(&with(ParameterValue::Text(cwd.clone())), &context);
            assert_eq!(refused.code.as_deref(), Some(code), "{cwd}: {refused:?}");
        }
        assert!(!gone.exists(), "never created");
        assert_eq!(launcher.runs().len(), 2, "nothing more started");
    }

    /// A Working folder from a variable (`{{ projects.current.repositories
    /// .www.path }}`, rendered by the core) is used as written; another
    /// step's output never names the program or the folder.
    #[test]
    fn a_folder_from_a_variable_is_used_and_a_step_output_never_is() {
        use deckpilot_core::resolution::Interpolation;
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let launcher = Recorded::default();
        let dir = tempfile::tempdir().unwrap();
        let www = dir.path().join("PLG WWW");
        std::fs::create_dir(&www).unwrap();
        let rendered = bound("start").with(
            "workingDirectory",
            ParameterValue::Text(www.to_string_lossy().into_owned()),
        );
        let variable = Provenances::from_entries([
            ("program".to_owned(), Provenance::Literal),
            ("arguments".to_owned(), Provenance::Literal),
            ("workingDirectory".to_owned(), Provenance::Template),
        ])
        .with_interpolation("workingDirectory", Interpolation::default());
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&variable);
        let started = Run::new(true).execute(&rendered, &context);
        assert!(started.is_success(), "{started:?}");
        assert_eq!(launcher.runs()[0].cwd.as_deref(), Some(www.as_path()));

        for key in ["program", "workingDirectory"] {
            let output = Provenances::from_entries([(key.to_owned(), Provenance::Template)])
                .with_interpolation(
                    key,
                    Interpolation {
                        node_output: true,
                        ..Interpolation::default()
                    },
                );
            let context = ExecutionContext::new(&profile, None, &machine)
                .with_terminals(&launcher)
                .with_provenance(&output);
            let parameters = system(&p.bonprix.to_string_lossy(), "start").with(
                "workingDirectory",
                ParameterValue::Text(www.to_string_lossy().into_owned()),
            );
            let refused = Run::new(true).execute(&parameters, &context);
            assert_eq!(
                refused.code.as_deref(),
                Some("invalid-arguments"),
                "{key}: {refused:?}"
            );
        }
        assert_eq!(launcher.runs().len(), 1, "nothing more started");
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

    /// Launch mode, also when `completion` is absent (every action saved
    /// before it existed): `started`, nothing to wait for. Wait mode hands
    /// the workflow the session; a value that is neither is refused before
    /// anything starts.
    #[test]
    fn completion_is_launch_unless_the_action_asks_to_wait() {
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let launcher = Recorded::default();
        let literal = from("arguments", Provenance::Literal);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&launcher)
            .with_provenance(&literal);
        for completion in [None, Some(COMPLETION_LAUNCH)] {
            let mut parameters = bound("start");
            if let Some(value) = completion {
                parameters = parameters.with(COMPLETION, ParameterValue::Choice(value.into()));
            }
            let started = Run::new(true).execute(&parameters, &context);
            assert!(started.is_success(), "{started:?}");
            assert_eq!(started.data["status"], "started");
            assert!(started.data["startedAt"].parse::<u64>().unwrap() > 0);
            assert!(!started.data.contains_key("exitCode"));
            assert_eq!(started.terminal, None, "{completion:?}");
        }
        let waited = Run::new(true).execute(
            &bound("start").with(COMPLETION, ParameterValue::Choice(COMPLETION_WAIT.into())),
            &context,
        );
        assert!(waited.is_success(), "{waited:?}");
        let Some(TerminalHandoff::Await {
            session,
            program,
            started_at,
        }) = waited.terminal.as_deref()
        else {
            panic!("{waited:?}")
        };
        assert_eq!((*session, program.as_str()), (3, "bonprix"));
        assert_eq!(waited.data["startedAt"], started_at.to_string());
        let refused = Run::new(true).execute(
            &bound("start").with(COMPLETION, ParameterValue::Choice("forever".into())),
            &context,
        );
        assert_eq!(refused.code.as_deref(), Some("invalid-arguments"));
        // Refused before anything started: a launch failure too.
        assert_eq!(refused.data["status"], "launchFailed");
        assert_eq!(refused.data["errorCode"], "invalid-arguments");
        assert_eq!(launcher.runs().len(), 3, "nothing more started");
    }

    /// A session that does not start is `launchFailed` with the launcher's
    /// code, never an exit code (in either mode).
    #[test]
    fn a_launch_failure_is_never_an_exit_code() {
        #[derive(Debug)]
        struct Refusing;
        impl TerminalLauncher for Refusing {
            fn start(&self, _: &TerminalRun) -> Result<u64, (&'static str, String)> {
                Err((
                    deckpilot_core::terminal::codes::START_FAILED,
                    "no such program".into(),
                ))
            }
        }
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let literal = from("arguments", Provenance::Literal);
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_terminals(&Refusing)
            .with_provenance(&literal);
        for completion in [COMPLETION_LAUNCH, COMPLETION_WAIT] {
            let failed = Run::new(true).execute(
                &bound("start").with(COMPLETION, ParameterValue::Choice(completion.into())),
                &context,
            );
            assert!(!failed.is_success());
            assert_eq!(
                failed.code.as_deref(),
                Some(deckpilot_core::terminal::codes::START_FAILED)
            );
            assert_eq!(failed.data["status"], "launchFailed");
            assert!(!failed.data.contains_key("exitCode"), "{failed:?}");
            assert_eq!(
                failed.terminal.as_deref(),
                Some(&TerminalHandoff::LaunchFailed {
                    code: deckpilot_core::terminal::codes::START_FAILED.into()
                })
            );
        }
    }

    /// The parameter is new and optional: an action saved without it is
    /// valid as it was.
    #[test]
    fn an_action_saved_without_completion_is_unchanged() {
        let run = Run::new(true);
        let definition = run.definition();
        let spec = definition
            .parameters
            .iter()
            .find(|p| p.key == COMPLETION)
            .unwrap();
        assert!(!spec.required && spec.default.is_none());
        let saved = bound("start");
        assert_eq!(definition.missing(&saved), Vec::<String>::new());
        let outputs: Vec<_> = definition
            .node
            .outputs
            .iter()
            .map(|o| o.key.as_str())
            .collect();
        assert_eq!(
            outputs,
            [
                "session",
                "status",
                "exitCode",
                "signal",
                "startedAt",
                "finishedAt",
                "durationMs",
                "errorCode"
            ]
        );
    }

    /// Records the effects set and ended, as the agent's registry would
    /// receive them.
    #[derive(Debug, Default)]
    struct Effects(Mutex<Vec<String>>);

    impl key_effects::KeyEffects for Effects {
        fn begin(&self, _: &key_effects::EffectOwner, _: Option<deckpilot_core::WorkflowId>) {}

        fn set(
            &self,
            request: key_effects::EffectRequest,
        ) -> Result<key_effects::EffectInstanceId, key_effects::EffectRefusal> {
            let key_effects::EffectTarget::Key(key) = &request.target else {
                panic!("targets arrive resolved: {request:?}")
            };
            let mut seen = self.0.lock().unwrap();
            seen.push(format!(
                "set {} {:?} on {}",
                request.spec.color(),
                request.layer,
                key
            ));
            Ok(key_effects::EffectInstanceId(seen.len() as u64))
        }

        fn clear(
            &self,
            _: &key_effects::EffectOwner,
            _: Option<key_effects::EffectTarget>,
            _: key_effects::ClearScope,
        ) -> Result<u32, key_effects::EffectRefusal> {
            Ok(0)
        }

        fn end(&self, _: &key_effects::EffectOwner) {
            self.0.lock().unwrap().push("end".into());
        }
    }

    fn pressed() -> deckpilot_core::TriggerKey {
        deckpilot_core::TriggerKey {
            device: deckpilot_device::DeviceId {
                model: deckpilot_device::DeviceModelId::new("elgato-mk2"),
                serial: "FX".into(),
            },
            control: deckpilot_device::ControlId::Key { index: 4 },
            profile: deckpilot_core::ProfileId::new(),
            layout: deckpilot_core::LayoutId::new(),
            page: deckpilot_core::PageId::new(),
            gesture: None,
        }
    }

    /// Runs `parameters` as `trigger` started it, with `launcher` and
    /// `effects`.
    fn run_from(
        parameters: &ActionParameters,
        trigger: Option<deckpilot_core::TriggerContext>,
        launcher: &dyn TerminalLauncher,
        effects: &Effects,
    ) -> ActionResult {
        use deckpilot_core::variables::doubles::{FixedDevice, FixedProjects, MemoryVariables};
        let p = programs();
        let profile = Profile::new("Work");
        let machine = machine(&p.bonprix.to_string_lossy());
        let literal = from("arguments", Provenance::Literal);
        let variables = MemoryVariables::new(profile.clone());
        let projects = FixedProjects::default();
        let device = FixedDevice(None);
        let mut resolution = deckpilot_core::variables::ResolutionContext::preview(profile.id);
        resolution.trigger = trigger;
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_dependencies(
                deckpilot_core::variables::ExecutionDependencies {
                    variables: &variables,
                    projects: &projects,
                    resources: &machine,
                    credentials: &deckpilot_core::NoCredentials,
                    device: &device,
                },
                &resolution,
            )
            .with_terminals(launcher)
            .with_key_effects(effects)
            .with_provenance(&literal);
        Run::new(true).execute(parameters, &context)
    }

    fn with_feedback() -> ActionParameters {
        bound("start").with(
            KEY_FEEDBACK,
            ParameterValue::Text(key_effects::TERMINAL_STATUS.into()),
        )
    }

    /// Off unless the action asks; on, the session carries the key that
    /// started it and the profile, for the agent to show; without a key
    /// trigger there is no key to show it on, and none is invented.
    #[test]
    fn key_feedback_goes_with_the_session_only_to_the_triggering_key() {
        let key = pressed();
        let by_key = Some(deckpilot_core::TriggerContext::from_key(
            deckpilot_core::RunOrigin::Key,
            key.clone(),
        ));
        let launcher = Recorded::default();
        let effects = Effects::default();
        assert!(run_from(&bound("start"), by_key.clone(), &launcher, &effects).is_success());
        assert!(run_from(&with_feedback(), by_key, &launcher, &effects).is_success());
        let scheduled = Some(deckpilot_core::TriggerContext::without_key(
            deckpilot_core::TriggerType::Schedule,
        ));
        assert!(run_from(&with_feedback(), scheduled, &launcher, &effects).is_success());
        let runs = launcher.runs();
        assert_eq!(runs[0].feedback, None, "absent is off");
        let feedback = runs[1].feedback.as_ref().unwrap();
        assert_eq!(feedback.key, key_effects::anchor_of(&key));
        assert_eq!(
            feedback.profile,
            key_effects::EffectProfile::terminal_status()
        );
        assert_eq!(runs[2].feedback, None, "no key, no feedback");
        // The module sets nothing itself while the session runs: the
        // agent's launcher does.
        assert!(effects.0.lock().unwrap().is_empty());
    }

    /// A session that never starts flashes the failure on the key, owned
    /// by that attempt alone (begun and ended at once: a completion runs
    /// out its own time).
    #[test]
    fn a_launch_failure_flashes_the_failure_on_the_key() {
        #[derive(Debug)]
        struct Refusing;
        impl TerminalLauncher for Refusing {
            fn start(&self, _: &TerminalRun) -> Result<u64, (&'static str, String)> {
                Err((
                    deckpilot_core::terminal::codes::START_FAILED,
                    "no such program".into(),
                ))
            }
        }
        let key = pressed();
        let effects = Effects::default();
        let failed = run_from(
            &with_feedback(),
            Some(deckpilot_core::TriggerContext::from_key(
                deckpilot_core::RunOrigin::Key,
                key.clone(),
            )),
            &Refusing,
            &effects,
        );
        assert_eq!(failed.data["status"], "launchFailed");
        assert_eq!(
            *effects.0.lock().unwrap(),
            [
                format!(
                    "set {} Completion on {}",
                    key_effects::FAILURE_RED,
                    key_effects::anchor_of(&key).key_ref()
                ),
                "end".to_owned()
            ]
        );
    }

    /// The parameter is optional without a default (never written unless
    /// the user turns it on); a profile that does not exist is refused when
    /// the action is saved.
    #[test]
    fn key_feedback_is_optional_and_checked() {
        let run = Run::new(true);
        let spec = run
            .definition()
            .parameters
            .iter()
            .find(|p| p.key == KEY_FEEDBACK)
            .unwrap();
        assert!(!spec.required && spec.default.is_none());
        assert_eq!(run.validate(&bound("start")), Vec::new());
        assert_eq!(run.validate(&with_feedback()), Vec::new());
        let problems = run.validate(
            &bound("start").with(KEY_FEEDBACK, ParameterValue::Text("builtin:rainbow".into())),
        );
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].to_string().contains(KEY_FEEDBACK));
        let refused = run_from(
            &bound("start").with(KEY_FEEDBACK, ParameterValue::Text("x y".into())),
            None,
            &Recorded::default(),
            &Effects::default(),
        );
        assert_eq!(refused.code.as_deref(), Some("effect-invalid"));
        // A value of a sensitive variable is refused, and never repeated.
        let secret = "builtin:s3cr3t";
        let refused = {
            use deckpilot_core::resolution::{Interpolation, Provenances};
            let p = programs();
            let profile = Profile::new("Work");
            let machine = machine(&p.bonprix.to_string_lossy());
            let provenance = Provenances::default().with_interpolation(
                KEY_FEEDBACK,
                Interpolation {
                    sensitive: true,
                    ..Interpolation::default()
                },
            );
            let launcher = Recorded::default();
            let context = ExecutionContext::new(&profile, None, &machine)
                .with_terminals(&launcher)
                .with_provenance(&provenance);
            Run::new(true).execute(
                &bound("start").with(KEY_FEEDBACK, ParameterValue::Text(secret.into())),
                &context,
            )
        };
        assert_eq!(refused.code.as_deref(), Some(codes::SENSITIVE_VALUE));
        assert!(!format!("{refused:?}").contains(secret), "{refused:?}");
        // A profile of the user's own (stored by a later version) is a
        // valid id; one that is not there shows nothing, and the program
        // runs as always.
        let custom = bound("start").with(
            KEY_FEEDBACK,
            ParameterValue::Text("0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a".into()),
        );
        assert_eq!(run.validate(&custom), Vec::new());
        let launcher = Recorded::default();
        let by_key = Some(deckpilot_core::TriggerContext::from_key(
            deckpilot_core::RunOrigin::Key,
            pressed(),
        ));
        assert!(run_from(&custom, by_key, &launcher, &Effects::default()).is_success());
        assert_eq!(launcher.runs()[0].feedback, None);
    }
}
