//! The action types of the `system` module.

use std::sync::Arc;
use std::time::{Duration, Instant};

use deckpilot_core::graph::{ActionEffect, MAX_TIMEOUT_MS, NodeSpec, OutputSpec, ValueKind};
use deckpilot_core::launch::{self, Launcher, OpenTarget};
use deckpilot_core::process::{ProcessLimits, minimal_environment};
use deckpilot_core::{
    ActionHandler, ActionParameters, ActionResult, ActionType, ActionTypeId, ButtonState,
    Capability, ExecutionContext, Os, ParameterError, ParameterKind, ParameterSpec, ParameterValue,
    RefreshPolicy, ResourceKind, StateError, TargetKind, TargetKinds,
};

use deckpilot_apps::Launchable;
use deckpilot_apps::close::Options as CloseOptions;

use crate::apps::Apps;
use crate::monitor::{self, Report, Sampler, Thresholds};
use crate::support::{self, Failure, fail};
use crate::{ALLOW_COMMANDS, codes};

pub const OPEN_APP: &str = "system.open-app";
pub const CLOSE_APP: &str = "system.close-app";
pub const OPEN_URL: &str = "system.open-url";
pub const OPEN_FILE: &str = "system.open-file";
pub const OPEN_DIRECTORY: &str = "system.open-directory";
pub const RUN_COMMAND: &str = "system.run-command";
pub const PROCESS_STATUS: &str = "system.process-status";
pub const CPU: &str = "system.cpu";
pub const MEMORY: &str = "system.memory";
pub const NETWORK: &str = "system.network";
pub const DISK: &str = "system.disk";

/// The icon of an Open key whose target is a file, and of one whose
/// target is unknown or not chosen: Open's own (`docs/system-actions.md`,
/// "The key's icon").
pub const FILE_ICON: &str = "file";
/// The icon of an Open key whose target is a folder: Open folder's.
pub const FOLDER_ICON: &str = "folder-open";

/// Longest time limit of a command, in seconds.
pub const MAX_COMMAND_SECONDS: i64 = 3600;
/// Output kept per stream of a command.
pub const MAX_COMMAND_OUTPUT: usize = 64 * 1024;

/// # Panics
///
/// Never for the constants of this module.
pub fn id(value: &str) -> ActionTypeId {
    ActionTypeId::new(value).expect("the action type id is valid")
}

pub fn handlers(
    launcher: &Arc<dyn Launcher>,
    apps: &Arc<dyn Apps>,
    sampler: &Arc<Sampler>,
    allow_commands: bool,
) -> Vec<Box<dyn ActionHandler>> {
    let opener = Opener {
        launcher: launcher.clone(),
        apps: apps.clone(),
    };
    vec![
        Box::new(OpenApp::with(opener.clone())),
        Box::new(OpenUrl::with(opener.clone())),
        Box::new(OpenFile::with(opener.clone())),
        Box::new(OpenDirectory::new(launcher.clone())),
        Box::new(CloseApp::new(apps.clone())),
        Box::new(RunCommand::new(allow_commands)),
        Box::new(ProcessStatus::new()),
        Box::new(Monitor::new(Metric::Cpu, sampler.clone())),
        Box::new(Monitor::new(Metric::Memory, sampler.clone())),
        Box::new(Monitor::new(Metric::Network, sampler.clone())),
        Box::new(Monitor::new(Metric::Disk, sampler.clone())),
    ]
}

fn definition(
    id_value: &str,
    name: &str,
    description: &str,
    parameters: Vec<ParameterSpec>,
    node: NodeSpec,
) -> ActionType {
    ActionType {
        editor_navigation: None,
        title: None,
        id: id(id_value),
        name: name.into(),
        description: description.into(),
        category: "System".into(),
        parameters,
        requires_project: false,
        deprecated: false,
        controls: Some(deckpilot_core::ActionControls::keys()),
        // Opening and running things makes sense everywhere but as a
        // display; the queries and monitors narrow this below.
        contexts: Some(deckpilot_core::ActionContexts::of([
            deckpilot_core::ActionContext::Key,
            deckpilot_core::ActionContext::Gesture,
            deckpilot_core::ActionContext::Sequence,
            deckpilot_core::ActionContext::Workflow,
        ])),
        node,
    }
}

fn parameter(key: &str, label: &str, kind: ParameterKind, required: bool) -> ParameterSpec {
    ParameterSpec {
        key: key.into(),
        label: label.into(),
        description: None,
        kind,
        required,
        default: None,
    }
}

fn described(spec: ParameterSpec, description: &str) -> ParameterSpec {
    ParameterSpec {
        description: Some(description.into()),
        ..spec
    }
}

fn resource(kind: Option<ResourceKind>) -> ParameterKind {
    ParameterKind::Resource {
        kind,
        local_path: false,
    }
}

fn text(max_length: usize, multiline: bool) -> ParameterKind {
    ParameterKind::Text {
        multiline,
        max_length: Some(max_length),
    }
}

/// Opening: quick, visible, safe to retry when it failed.
fn opens(icon: &str, outputs: Vec<OutputSpec>) -> NodeSpec {
    NodeSpec {
        icon: Some(icon.into()),
        outputs,
        timeout_ms: 15_000,
        retry_safe: true,
        idempotent: false,
        effect: ActionEffect::Opens,
        ..NodeSpec::default()
    }
}

fn open_with(
    launcher: &dyn Launcher,
    context: &ExecutionContext<'_>,
    target: &OpenTarget,
) -> Result<(), Failure> {
    context
        .permit(Capability::OpenExternal)
        .map_err(ActionResult::from)?;
    let plan = launch::plan(Os::current(), target).map_err(|e| fail(e.code(), e.to_string()))?;
    launcher
        .launch(&plan)
        .map_err(|e| fail(e.code(), e.to_string()))
}

/// The one launch service of Open, Open Application and Website: what an
/// application value opens with comes from `deckpilot-apps` (a Linux
/// `.desktop` entry's `Exec`, a Windows App Paths executable or
/// `AppUserModelID`), and the core's launch plan runs it without a shell.
#[derive(Debug, Clone)]
pub struct Opener {
    pub launcher: Arc<dyn Launcher>,
    pub apps: Arc<dyn Apps>,
}

/// What an application is opened with.
#[derive(Debug, Clone)]
pub enum With {
    /// Its arguments (Open Application).
    Arguments(Vec<String>),
    /// A web page (Website with a browser).
    Url(String),
    /// A file or folder (Open with).
    Path(std::path::PathBuf),
}

/// A failure of `deckpilot-apps`, as the action's result.
pub fn app_failure(error: deckpilot_apps::AppError) -> Failure {
    fail(error.code, error.message)
}

impl Opener {
    fn launcher(&self) -> &dyn Launcher {
        self.launcher.as_ref()
    }

    /// Opens `application` (an application resource's value) with `with`.
    pub fn application(
        &self,
        context: &ExecutionContext<'_>,
        application: &str,
        with: With,
    ) -> Result<(), Failure> {
        context
            .permit(Capability::OpenExternal)
            .map_err(ActionResult::from)?;
        let targets = match &with {
            With::Arguments(arguments) => arguments.clone(),
            With::Url(url) => vec![url.clone()],
            With::Path(path) => vec![path.to_string_lossy().into_owned()],
        };
        let target = match self
            .apps
            .launchable(application, &targets)
            .map_err(app_failure)?
        {
            Launchable::Application(value) => match with {
                With::Arguments(arguments) => OpenTarget::Application {
                    application: value,
                    arguments,
                },
                With::Url(url) => OpenTarget::PathWith {
                    path: url.into(),
                    application: value,
                },
                With::Path(path) => OpenTarget::PathWith {
                    path,
                    application: value,
                },
            },
            Launchable::Program { program, arguments } => OpenTarget::Application {
                application: program.to_string_lossy().into_owned(),
                arguments,
            },
            Launchable::File(path) => OpenTarget::Path(path),
        };
        open_with(self.launcher(), context, &target)
    }
}

fn outcome(result: Result<ActionResult, Failure>) -> ActionResult {
    result.unwrap_or_else(|failure| failure)
}

/// Arguments are a list: each is passed as it is.
fn arguments_kind() -> ParameterKind {
    ParameterKind::Lines {
        item_label: Some("Argument".into()),
        max_items: Some(support::MAX_ARGUMENTS),
        max_length: Some(support::MAX_ARGUMENT_CHARS),
    }
}

const ARGUMENTS_HELP: &str = "Each argument is passed as it is: nothing is split on spaces or \
                              interpreted by a shell.";

/// The application parameter of Open Application and Close Application.
fn application_parameter() -> ParameterSpec {
    described(
        parameter(
            "application",
            "Application",
            resource(Some(ResourceKind::Application)),
            true,
        ),
        "An installed application, chosen on this computer and kept there: its macOS bundle \
         identifier, Windows App Paths name or AppUserModelID, or Linux desktop-file id, else \
         its path. Bound again on each computer; never exported.",
    )
}

/// `system.open-app` (Open Application): starts an application bound as a
/// resource.
#[derive(Debug)]
pub struct OpenApp {
    definition: ActionType,
    opener: Opener,
}

impl OpenApp {
    /// With this computer's applications.
    pub fn new(launcher: Arc<dyn Launcher>) -> Self {
        Self::with(Opener {
            launcher,
            apps: Arc::new(crate::apps::SystemApps),
        })
    }

    pub fn with(opener: Opener) -> Self {
        Self {
            definition: definition(
                OPEN_APP,
                "Open Application",
                "Starts an application installed on this computer, optionally with arguments.",
                vec![
                    application_parameter(),
                    described(
                        parameter("arguments", "Arguments", arguments_kind(), false),
                        ARGUMENTS_HELP,
                    ),
                ],
                opens(
                    "app-window",
                    vec![OutputSpec::new(
                        "application",
                        "Application",
                        ValueKind::Text,
                    )],
                ),
            ),
            opener,
        }
    }
}

impl ActionHandler for OpenApp {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        outcome((|| {
            let application = support::resolve(
                context,
                parameters.resource("application"),
                Some(ResourceKind::Application),
                "application",
            )?;
            let arguments = support::arguments(parameters.text("arguments"))?;
            self.opener
                .application(context, &application, With::Arguments(arguments))?;
            Ok(ActionResult::success(format!("opened {application}"))
                .with_data("application", application))
        })())
    }
}

/// `system.open-url` (Website): opens a web page in the default browser
/// or a chosen one. A `mailto:` address, which saved actions may hold,
/// still opens in the mail program, never with a chosen browser.
#[derive(Debug)]
pub struct OpenUrl {
    definition: ActionType,
    opener: Opener,
}

/// `url` as named in a result's message: its scheme and host, never a
/// path, query or fragment, which may carry a token (#661).
fn shown(url: &str) -> String {
    deckpilot_core::paths::shown_url_text(url).unwrap_or_else(|| "the page".to_owned())
}

/// The result of opening `url`. The message names it as [`shown`] does.
/// The `url` output is its origin (kept in history and shown in a run);
/// `fullUrl` is the address itself for later nodes, private data kept out
/// of history and run events (#661).
fn opened(url: &str) -> ActionResult {
    let origin = url::Url::parse(url)
        .map(|parsed| deckpilot_core::paths::url_origin(&parsed))
        .unwrap_or_default();
    ActionResult::success(format!("opened {}", shown(url)))
        .with_data("url", origin)
        .with_data("fullUrl", url)
}

/// A saved mail address: opened as before (`paths::web_url`).
fn is_mail(text: &str) -> bool {
    text.trim().to_ascii_lowercase().starts_with("mailto:")
}

impl OpenUrl {
    /// With this computer's applications.
    pub fn new(launcher: Arc<dyn Launcher>) -> Self {
        Self::with(Opener {
            launcher,
            apps: Arc::new(crate::apps::SystemApps),
        })
    }

    pub fn with(opener: Opener) -> Self {
        Self {
            definition: definition(
                OPEN_URL,
                "Website",
                "Opens a web page (http or https) in the default browser or in a browser chosen \
                 on this computer.",
                vec![
                    described(
                        parameter("url", "URL", text(2048, false), true),
                        "An http or https address; https:// is added when no scheme is written. \
                         Other schemes are refused because they can start programs.",
                    ),
                    described(
                        parameter(
                            "browser",
                            "Open with",
                            resource(Some(ResourceKind::Application)),
                            false,
                        ),
                        "A browser installed on this computer; the default browser when empty.",
                    ),
                ],
                opens(
                    "globe",
                    vec![
                        // Kept in history and shown in a run: the origin
                        // only, never a path or query that may carry a
                        // token (#661).
                        OutputSpec::new("url", "Site (scheme, host, port)", ValueKind::Url),
                        // The address opened, for later nodes; kept out of
                        // history and run events like a response body.
                        OutputSpec::new("fullUrl", "Full URL", ValueKind::Url).private_data(),
                    ],
                ),
            ),
            opener,
        }
    }

    fn open(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<ActionResult, Failure> {
        let text = parameters.text("url").unwrap_or_default();
        let browser = parameters.resource("browser");
        if is_mail(text) {
            if browser.is_some() {
                return Err(fail(
                    codes::INVALID_URL,
                    "a mail address opens in the mail program, not in a browser",
                ));
            }
            let url = support::web_url(text)?;
            open_with(
                self.opener.launcher(),
                context,
                &OpenTarget::Url(url.clone()),
            )?;
            return Ok(opened(&url));
        }
        let url = deckpilot_core::paths::website_url(text)?;
        let default = |context: &ExecutionContext<'_>| {
            open_with(
                self.opener.launcher(),
                context,
                &OpenTarget::Url(url.clone()),
            )
        };
        let Some(reference) = browser else {
            default(context)?;
            return Ok(opened(&url));
        };
        let chosen = support::resolve(
            context,
            Some(reference),
            Some(ResourceKind::Application),
            "browser",
        )?;
        match self
            .opener
            .application(context, &chosen, With::Url(url.clone()))
        {
            Ok(()) => Ok(opened(&url)),
            // The chosen browser was uninstalled or moved: the page still
            // opens, in the default browser, and the result says so.
            Err(failure) if failure.code.as_deref() == Some(codes::NOT_FOUND) => {
                default(context)?;
                let mut result = opened(&url).with_data("fallback", "default-browser");
                result.message = format!(
                    "opened {} in the default browser: the chosen browser is not \
                     installed any more ({})",
                    shown(&url),
                    failure.message
                );
                Ok(result)
            }
            Err(failure) => Err(failure),
        }
    }
}

impl ActionHandler for OpenUrl {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    /// A URL written as it is must be one that opens; a template or a
    /// reference is checked when it runs.
    fn validate(&self, parameters: &ActionParameters) -> Vec<ParameterError> {
        let Some(text) = parameters.text("url") else {
            return Vec::new();
        };
        let problem = if is_mail(text) {
            if parameters.resource("browser").is_some() {
                Some("a mail address opens in the mail program, not in a browser".to_owned())
            } else {
                support::web_url(text).err().map(|e| e.message)
            }
        } else {
            deckpilot_core::paths::website_url(text)
                .err()
                .map(|e| e.message)
        };
        problem
            .map(|reason| ParameterError::Invalid {
                key: "url".into(),
                reason,
            })
            .into_iter()
            .collect()
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        outcome(self.open(parameters, context))
    }
}

fn location_parameters(directory: bool) -> Vec<ParameterSpec> {
    vec![
        described(
            parameter(
                "location",
                if directory { "Folder" } else { "Location" },
                resource(directory.then_some(ResourceKind::Directory)),
                true,
            ),
            if directory {
                "A folder resource, e.g. the project's repository."
            } else {
                "A file, folder or application chosen on this computer and kept there (never \
                 exported), or a folder the file is in, e.g. the project's repository."
            },
        ),
        described(
            parameter(
                "path",
                if directory { "Subfolder" } else { "File" },
                text(1024, false),
                false,
            ),
            if directory {
                "Relative to the resource, e.g. docs. It cannot leave the resource."
            } else {
                "Optional: a file or folder inside a folder resource, e.g. docs/README.md. It \
                 cannot leave the resource. Empty: the resource itself opens."
            },
        ),
    ]
}

/// A resource that is gone says so, and where to choose it again.
fn moved(failure: Failure) -> Failure {
    if failure.code.as_deref() == Some(codes::NOT_FOUND) {
        let message = format!(
            "{}; it may have been moved or deleted. Choose it again in the action or in \
             Settings › Resources",
            failure.message
        );
        return fail(codes::NOT_FOUND, message);
    }
    failure
}

fn resolve_location(
    parameters: &ActionParameters,
    context: &ExecutionContext<'_>,
    directory: bool,
) -> Result<std::path::PathBuf, Failure> {
    let base = support::resolve(
        context,
        parameters.resource("location"),
        directory.then_some(ResourceKind::Directory),
        "location",
    )?;
    support::existing_inside(&base, parameters.text("path"), directory).map_err(moved)
}

/// `system.open-file` (Open): opens a file, folder or application with
/// its default association, or a file with a chosen application.
#[derive(Debug)]
pub struct OpenFile {
    definition: ActionType,
    opener: Opener,
}

impl OpenFile {
    /// With this computer's applications.
    pub fn new(launcher: Arc<dyn Launcher>) -> Self {
        Self::with(Opener {
            launcher,
            apps: Arc::new(crate::apps::SystemApps),
        })
    }

    pub fn with(opener: Opener) -> Self {
        let mut parameters = location_parameters(false);
        parameters.push(described(
            parameter(
                "application",
                "Open with",
                resource(Some(ResourceKind::Application)),
                false,
            ),
            "An application installed on this computer; the default application when empty.",
        ));
        Self {
            definition: definition(
                OPEN_FILE,
                "Open",
                "Opens a file, folder or application chosen on this computer with its default \
                 application, or a file with a chosen one.",
                parameters,
                opens(
                    FILE_ICON,
                    vec![OutputSpec::new("path", "Path", ValueKind::Path)],
                ),
            ),
            opener,
        }
    }
}

impl ActionHandler for OpenFile {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        outcome((|| {
            let path = resolve_location(parameters, context, false)?;
            match parameters.resource("application") {
                Some(reference) => {
                    let application = support::resolve(
                        context,
                        Some(reference),
                        Some(ResourceKind::Application),
                        "application",
                    )?;
                    self.opener
                        .application(context, &application, With::Path(path.clone()))?;
                }
                None => open_with(
                    self.opener.launcher(),
                    context,
                    &OpenTarget::Path(path.clone()),
                )?,
            }
            let shown = path.display().to_string();
            Ok(ActionResult::success(format!("opened {shown}")).with_data("path", shown))
        })())
    }

    /// A folder for a folder, a document for a file; Open's own icon
    /// (`None`) when nothing is chosen or the target cannot be told
    /// without guessing: missing, not a local file or folder, or a path
    /// given by a variable, known only when the action runs.
    fn automatic_symbol(
        &self,
        parameters: &ActionParameters,
        targets: &dyn TargetKinds,
    ) -> Option<String> {
        let location = parameters.resource("location")?;
        let path = match parameters.get("path") {
            None => None,
            Some(ParameterValue::Text(path)) => Some(path.as_str()),
            Some(_) => return None,
        };
        match targets.kind_of(location, path) {
            TargetKind::Directory => Some(FOLDER_ICON.into()),
            TargetKind::File => Some(FILE_ICON.into()),
            TargetKind::Unknown => None,
        }
    }
}

/// `system.open-directory`: opens a folder in the file manager. Replaced
/// by Open for new actions (deprecated); saved ones run unchanged.
#[derive(Debug)]
pub struct OpenDirectory {
    definition: ActionType,
    launcher: Arc<dyn Launcher>,
}

impl OpenDirectory {
    pub fn new(launcher: Arc<dyn Launcher>) -> Self {
        let mut this = Self {
            definition: definition(
                OPEN_DIRECTORY,
                "Open folder",
                "Opens a folder resource, or a folder inside it, in the file manager.",
                location_parameters(true),
                opens(
                    FOLDER_ICON,
                    vec![OutputSpec::new("path", "Path", ValueKind::Path)],
                ),
            ),
            launcher,
        };
        // Open opens folders too: saved actions, keys and workflow nodes
        // of Open folder keep working (and their folder icon), but it is
        // not offered for new ones.
        this.definition.deprecated = true;
        this
    }
}

impl ActionHandler for OpenDirectory {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        outcome((|| {
            let path = resolve_location(parameters, context, true)?;
            open_with(
                self.launcher.as_ref(),
                context,
                &OpenTarget::Path(path.clone()),
            )?;
            let shown = path.display().to_string();
            Ok(ActionResult::success(format!("opened {shown}")).with_data("path", shown))
        })())
    }
}

/// `system.close-app` (Close Application): quits the running instances of
/// an application bound as a resource that the current user owns,
/// gracefully, and forced only with `force` (`deckpilot_apps::close`).
/// Only in runs the user started, like a plugin's privileged calls.
#[derive(Debug)]
pub struct CloseApp {
    definition: ActionType,
    apps: Arc<dyn Apps>,
}

impl CloseApp {
    pub fn new(apps: Arc<dyn Apps>) -> Self {
        let mut force = described(
            parameter(
                "force",
                "Force quit if it does not close",
                ParameterKind::Boolean,
                true,
            ),
            "Off: the application is asked to quit, as with its Quit command, and may ask to \
             save first. On: what is still running after 5 seconds is ended at once, and unsaved \
             work is lost.",
        );
        force.default = Some(ParameterValue::Boolean(false));
        Self {
            definition: definition(
                CLOSE_APP,
                "Close Application",
                "Quits an application chosen on this computer: every instance you run, \
                 gracefully first. Never another user's programs or the system's.",
                vec![application_parameter(), force],
                NodeSpec {
                    icon: Some("app-window".into()),
                    outputs: vec![
                        OutputSpec::new("instances", "Instances found", ValueKind::Integer),
                        OutputSpec::new("closed", "Closed", ValueKind::Boolean),
                        OutputSpec::new("forced", "Forced", ValueKind::Integer),
                    ],
                    // The grace period, a forced close and its check.
                    timeout_ms: 15_000,
                    retry_safe: true,
                    idempotent: false,
                    cancellable: true,
                    effect: ActionEffect::Modifies,
                    ..NodeSpec::default()
                },
            ),
            apps,
        }
    }

    fn close(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<ActionResult, Failure> {
        if !context
            .origin()
            .is_some_and(deckpilot_core::RunOrigin::is_user_initiated)
        {
            return Err(fail(
                codes::NOT_USER_INITIATED,
                "Close Application runs only when you start it (a key, a gesture, the app or a \
                 workflow you started), never from a schedule, an event or a simulated press",
            ));
        }
        for capability in [Capability::ProcessInspect, Capability::ProcessControl] {
            context.permit(capability).map_err(ActionResult::from)?;
        }
        let application = support::resolve(
            context,
            parameters.resource("application"),
            Some(ResourceKind::Application),
            "application",
        )?;
        let target = self.apps.close_target(&application).map_err(app_failure)?;
        let force = parameters.boolean("force").unwrap_or(false);
        let options = CloseOptions {
            force,
            ..CloseOptions::default()
        };
        let wait = |duration: Duration| context.wait(duration);
        let report = self
            .apps
            .close(&target, options, &wait)
            .map_err(app_failure)?;
        let name = target.describe();
        if report.interrupted {
            return Err(fail(
                deckpilot_apps::codes::INTERRUPTED,
                format!(
                    "the run was cancelled or ran out of time while {name} had time to quit; \
                     nothing was forced, and {} instance(s) may still be running",
                    report.remaining
                ),
            ));
        }
        let closed = report.remaining == 0;
        let left_alone = if report.skipped > 0 {
            format!(
                " ({} of another user or protected left alone)",
                report.skipped
            )
        } else {
            String::new()
        };
        let message = match (report.instances, closed) {
            (0, _) => format!("{name} is not running{left_alone}"),
            (_, true) if report.forced > 0 => format!(
                "closed {name}: {} of {} forced{left_alone}",
                report.forced, report.instances
            ),
            (1, true) => format!("closed {name}{left_alone}"),
            (n, true) => format!("closed {n} instances of {name}{left_alone}"),
            (_, false) if force => {
                return Err(fail(
                    deckpilot_apps::codes::CLOSE_FAILED,
                    format!(
                        "{name} is still running after force quit ({} of {} left)",
                        report.remaining, report.instances
                    ),
                ));
            }
            (_, false) => format!(
                "asked {name} to quit; it is still running (it may be asking to save). Turn on \
                 “Force quit if it does not close” to end it"
            ),
        };
        Ok(ActionResult::success(message)
            .with_data("instances", report.instances.to_string())
            .with_data("closed", closed.to_string())
            .with_data("forced", report.forced.to_string()))
    }
}

impl ActionHandler for CloseApp {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        outcome(self.close(parameters, context))
    }
}

/// `system.run-command`: runs a program bound as a resource with an
/// argument list, waits for it and reports its exit code and output.
#[derive(Debug)]
pub struct RunCommand {
    definition: ActionType,
    allowed: bool,
}

impl RunCommand {
    pub fn new(allowed: bool) -> Self {
        let mut timeout = described(
            parameter(
                "timeoutSeconds",
                "Time limit (s)",
                ParameterKind::Integer {
                    min: Some(1),
                    max: Some(MAX_COMMAND_SECONDS),
                },
                true,
            ),
            "The program is stopped after this long.",
        );
        timeout.default = Some(ParameterValue::Integer(60));
        let mut fail_on_error = described(
            parameter(
                "failOnNonZero",
                "Fail on a non-zero exit code",
                ParameterKind::Boolean,
                true,
            ),
            "When off, the exit code is only reported and the node succeeds.",
        );
        fail_on_error.default = Some(ParameterValue::Boolean(true));
        Self {
            definition: definition(
                RUN_COMMAND,
                "Run command",
                "Runs a program bound as a resource with arguments, without a shell, and \
                 reports its exit code and output. Must be allowed in the System settings.",
                vec![
                    described(
                        parameter("program", "Program", resource(None), true),
                        "A resource bound to an absolute path or a program name on PATH.",
                    ),
                    described(
                        parameter("arguments", "Arguments", arguments_kind(), false),
                        ARGUMENTS_HELP,
                    ),
                    described(
                        parameter(
                            "workingDirectory",
                            "Working folder",
                            resource(Some(ResourceKind::Directory)),
                            false,
                        ),
                        "Your home folder when empty.",
                    ),
                    timeout,
                    fail_on_error,
                ],
                NodeSpec {
                    icon: Some("terminal".into()),
                    outputs: vec![
                        OutputSpec::new("exitCode", "Exit code", ValueKind::Integer),
                        OutputSpec::new("stdout", "Output", ValueKind::Text).private_data(),
                        OutputSpec::new("stderr", "Error output", ValueKind::Text).private_data(),
                        OutputSpec::new("outputTruncated", "Output truncated", ValueKind::Boolean),
                        OutputSpec::new("durationMs", "Duration (ms)", ValueKind::Integer),
                    ],
                    // A workflow node runs at most MAX_TIMEOUT_MS; the
                    // command's own longer limit applies outside workflows.
                    timeout_ms: MAX_TIMEOUT_MS,
                    retry_safe: false,
                    idempotent: false,
                    cancellable: true,
                    effect: ActionEffect::Modifies,
                    ..NodeSpec::default()
                },
            ),
            allowed,
        }
    }

    fn run(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<ActionResult, Failure> {
        if !self.allowed {
            return Err(fail(
                codes::COMMANDS_DISABLED,
                format!(
                    "running commands is not allowed on this computer; turn on “Allow running \
                     commands” ({ALLOW_COMMANDS}) in Settings → System"
                ),
            ));
        }
        let value = support::resolve(context, parameters.resource("program"), None, "program")?;
        let program = support::program(&value)?;
        let arguments = support::arguments(parameters.text("arguments"))?;
        let directory = match parameters.resource("workingDirectory") {
            Some(reference) => support::existing(
                support::resolve(
                    context,
                    Some(reference),
                    Some(ResourceKind::Directory),
                    "working folder",
                )?
                .into(),
                true,
            )?,
            None => std::env::home_dir().unwrap_or_else(std::env::temp_dir),
        };
        let seconds = parameters
            .integer("timeoutSeconds")
            .unwrap_or(60)
            .clamp(1, MAX_COMMAND_SECONDS);
        let mut command = std::process::Command::new(&program);
        command.args(&arguments).current_dir(&directory);
        minimal_environment(&mut command, &[]);
        let name = program
            .file_name()
            .map_or_else(|| value.clone(), |n| n.to_string_lossy().into_owned());
        context.report_progress(None, format!("running {name}"));
        let begun = Instant::now();
        let output = context
            .run_process(
                command,
                Duration::from_secs(seconds.unsigned_abs()),
                ProcessLimits {
                    max_output: MAX_COMMAND_OUTPUT,
                    ..ProcessLimits::default()
                },
            )
            .map_err(|error| fail(error.code(), format!("{name}: {error}")))?;
        let elapsed = begun.elapsed().as_millis();
        let code = output.code.unwrap_or(-1);
        let message = format!("{name} exited with code {code} after {elapsed} ms");
        let failed = !output.success() && parameters.boolean("failOnNonZero").unwrap_or(true);
        let result = if failed {
            ActionResult::error(codes::EXIT_NONZERO, message)
        } else {
            ActionResult::success(message)
        };
        let trim = |s: &str| s.trim_end_matches(['\n', '\r']).to_owned();
        Ok(result
            .with_data("exitCode", code.to_string())
            .with_data("stdout", trim(&output.stdout))
            .with_data("stderr", trim(&output.stderr))
            .with_data(
                "outputTruncated",
                (output.stdout_truncated || output.stderr_truncated).to_string(),
            )
            .with_data("durationMs", elapsed.to_string()))
    }
}

impl ActionHandler for RunCommand {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        outcome(self.run(parameters, context))
    }
}

/// `system.process-status`: whether programs with a name are running.
#[derive(Debug)]
pub struct ProcessStatus {
    definition: ActionType,
}

impl ProcessStatus {
    pub fn new() -> Self {
        let status = Self {
            definition: definition(
                PROCESS_STATUS,
                "Program status",
                "Reports whether a program with this name is running, and how many. Reads \
                 only names and process ids, never command lines or environments.",
                vec![described(
                    parameter("name", "Program name", text(255, false), true),
                    "As shown by the system, e.g. Docker, code or slack.exe. Case and a \
                     trailing .exe are ignored.",
                )],
                NodeSpec {
                    icon: Some("activity".into()),
                    outputs: vec![
                        OutputSpec::new("running", "Running", ValueKind::Boolean),
                        OutputSpec::new("count", "Count", ValueKind::Integer),
                        OutputSpec::new("pids", "Process ids", ValueKind::Text),
                    ],
                    timeout_ms: 10_000,
                    retry_safe: true,
                    idempotent: true,
                    ..NodeSpec::default()
                },
            ),
        };
        // A query: its result drives a step condition or later nodes,
        // and is invisible on a key.
        Self {
            definition: ActionType {
                contexts: Some(deckpilot_core::ActionContexts::of([
                    deckpilot_core::ActionContext::Sequence,
                    deckpilot_core::ActionContext::Workflow,
                ])),
                ..status.definition
            },
        }
    }
}

impl Default for ProcessStatus {
    fn default() -> Self {
        Self::new()
    }
}

/// A process name as compared: lower case, without `.exe`.
pub fn normalize_process_name(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    lower
        .strip_suffix(".exe")
        .map_or(lower.clone(), str::to_owned)
}

impl ActionHandler for ProcessStatus {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        if let Err(denied) = context.permit(Capability::ProcessInspect) {
            return denied.into();
        }
        let wanted = normalize_process_name(parameters.text("name").unwrap_or_default());
        let mut system = sysinfo::System::new();
        system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing(),
        );
        let mut pids: Vec<u32> = system
            .processes()
            .iter()
            .filter(|(_, process)| {
                normalize_process_name(&process.name().to_string_lossy()) == wanted
            })
            .map(|(pid, _)| pid.as_u32())
            .collect();
        pids.sort_unstable();
        let count = pids.len();
        let shown: Vec<String> = pids.iter().take(20).map(ToString::to_string).collect();
        let message = match count {
            0 => format!("{wanted} is not running"),
            1 => format!("{wanted} is running"),
            n => format!("{n} {wanted} processes are running"),
        };
        ActionResult::success(message)
            .with_data("running", (count > 0).to_string())
            .with_data("count", count.to_string())
            .with_data("pids", shown.join(","))
    }
}

/// What a monitor action reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Cpu,
    Memory,
    Network,
    Disk,
}

const WARNING: &str = "warningPercent";
const CRITICAL: &str = "criticalPercent";

fn percent_parameter(key: &str, label: &str, default: i64, description: &str) -> ParameterSpec {
    let mut spec = described(
        parameter(
            key,
            label,
            ParameterKind::Integer {
                min: Some(0),
                max: Some(100),
            },
            true,
        ),
        description,
    );
    spec.default = Some(ParameterValue::Integer(default));
    spec
}

/// The warning and critical thresholds: of use, or with `free` of free
/// space.
fn threshold_parameters(free: bool) -> Vec<ParameterSpec> {
    if free {
        vec![
            percent_parameter(
                WARNING,
                "Warning at (% free)",
                20,
                "The key turns amber when this share of the volume or less is free.",
            ),
            percent_parameter(
                CRITICAL,
                "Critical at (% free)",
                10,
                "The key turns red when this share of the volume or less is free.",
            ),
        ]
    } else {
        vec![
            percent_parameter(
                WARNING,
                "Warning at (%)",
                70,
                "The key turns amber at this use or more.",
            ),
            percent_parameter(
                CRITICAL,
                "Critical at (%)",
                90,
                "The key turns red at this use or more.",
            ),
        ]
    }
}

fn thresholds(parameters: &ActionParameters, warning: u8, critical: u8) -> Thresholds {
    let read = |key: &str, default: u8| {
        parameters
            .integer(key)
            .and_then(|value| u8::try_from(value.clamp(0, 100)).ok())
            .unwrap_or(default)
    };
    Thresholds {
        warning: read(WARNING, warning),
        critical: read(CRITICAL, critical),
    }
}

/// A read-only monitor node: quick and safe to retry. CPU and network wait
/// for a second reading, and that wait ends when the run is cancelled.
fn monitors(icon: &str, outputs: Vec<OutputSpec>, cancellable: bool) -> NodeSpec {
    NodeSpec {
        icon: Some(icon.into()),
        outputs,
        timeout_ms: 10_000,
        retry_safe: true,
        idempotent: true,
        cancellable,
        effect: ActionEffect::ReadOnly,
        ..NodeSpec::default()
    }
}

fn level_output() -> OutputSpec {
    OutputSpec::new("level", "Level (ok, warning, critical)", ValueKind::Text)
}

fn monitor_definition(metric: Metric) -> ActionType {
    ActionType {
        // A live reading on a key's face, or a value for a workflow.
        contexts: Some(deckpilot_core::ActionContexts::of([
            deckpilot_core::ActionContext::Display,
            deckpilot_core::ActionContext::Workflow,
        ])),
        ..monitor_type(metric)
    }
}

fn monitor_type(metric: Metric) -> ActionType {
    match metric {
        Metric::Cpu => definition(
            CPU,
            "CPU usage",
            "Reports the total CPU use of this computer in percent. A key shows it live, with \
             the recent values as a chart.",
            threshold_parameters(false),
            monitors(
                "cpu",
                vec![
                    OutputSpec::new("usagePercent", "CPU use (%)", ValueKind::Integer),
                    level_output(),
                ],
                true,
            ),
        ),
        Metric::Memory => definition(
            MEMORY,
            "Memory usage",
            "Reports how much of this computer's memory is in use, in percent and GiB. A key \
             shows it live.",
            threshold_parameters(false),
            monitors(
                "memory-stick",
                vec![
                    OutputSpec::new("usedPercent", "Memory used (%)", ValueKind::Integer),
                    OutputSpec::new("usedBytes", "Memory used (bytes)", ValueKind::Integer),
                    OutputSpec::new("totalBytes", "Memory installed (bytes)", ValueKind::Integer),
                    level_output(),
                ],
                false,
            ),
        ),
        Metric::Network => definition(
            NETWORK,
            "Network throughput",
            "Reports how many bytes per second this computer receives and sends. A key shows \
             it live.",
            vec![described(
                parameter("interface", "Interface", text(64, false), false),
                "A network interface, e.g. en0, eth0 or Wi-Fi; case is ignored. Empty: all \
                 interfaces except loopback, added up.",
            )],
            monitors(
                "network",
                vec![
                    OutputSpec::new(
                        "receivedPerSecond",
                        "Received (bytes/s)",
                        ValueKind::Integer,
                    ),
                    OutputSpec::new("transmittedPerSecond", "Sent (bytes/s)", ValueKind::Integer),
                    OutputSpec::new("interfaces", "Interfaces", ValueKind::Text),
                ],
                true,
            ),
        ),
        Metric::Disk => {
            let mut parameters = vec![described(
                parameter(
                    "location",
                    "Folder",
                    resource(Some(ResourceKind::Directory)),
                    false,
                ),
                "A folder resource on the volume, e.g. the project's repository. Empty: the \
                 volume of your home folder.",
            )];
            parameters.extend(threshold_parameters(true));
            definition(
                DISK,
                "Disk space",
                "Reports the free space of the volume a folder is on. A key shows it live.",
                parameters,
                monitors(
                    "hard-drive",
                    vec![
                        OutputSpec::new("freePercent", "Free (%)", ValueKind::Integer),
                        OutputSpec::new("freeBytes", "Free (bytes)", ValueKind::Integer),
                        OutputSpec::new("totalBytes", "Size (bytes)", ValueKind::Integer),
                        OutputSpec::new("mountPoint", "Volume", ValueKind::Path),
                        level_output(),
                    ],
                    false,
                ),
            )
        }
    }
}

/// `system.cpu`, `system.memory`, `system.network` and `system.disk`: a
/// value read through the module's shared [`Sampler`]. Pressing the key
/// reports it as the message and outputs; the key shows it live.
#[derive(Debug)]
pub struct Monitor {
    definition: ActionType,
    metric: Metric,
    sampler: Arc<Sampler>,
}

impl Monitor {
    pub fn new(metric: Metric, sampler: Arc<Sampler>) -> Self {
        Self {
            definition: monitor_definition(metric),
            metric,
            sampler,
        }
    }

    fn measure(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<Report, Failure> {
        let failed = |error: StateError| fail(&error.code, error.message);
        match self.metric {
            Metric::Cpu => {
                let (usage, history) = self.sampler.cpu(context).map_err(failed)?;
                Ok(monitor::cpu_report(
                    usage,
                    &history,
                    thresholds(parameters, 70, 90),
                ))
            }
            Metric::Memory => {
                let memory = self.sampler.memory().map_err(failed)?;
                monitor::memory_report(memory, thresholds(parameters, 70, 90)).map_err(failed)
            }
            Metric::Network => {
                let rates = self.sampler.network(context).map_err(failed)?;
                monitor::network_report(&rates, parameters.text("interface")).map_err(failed)
            }
            Metric::Disk => {
                let folder: std::path::PathBuf = match parameters.resource("location") {
                    Some(reference) => support::resolve(
                        context,
                        Some(reference),
                        Some(ResourceKind::Directory),
                        "folder",
                    )?
                    .into(),
                    None => std::env::home_dir().ok_or_else(|| {
                        fail(codes::NOT_FOUND, "this computer has no home folder")
                    })?,
                };
                let canonical = std::fs::canonicalize(&folder).map_err(|_| {
                    fail(
                        codes::NOT_FOUND,
                        format!("{} does not exist", folder.display()),
                    )
                })?;
                let volumes = self.sampler.volumes();
                let volume = monitor::volume_for(&canonical, &volumes).ok_or_else(|| {
                    fail(
                        codes::UNAVAILABLE,
                        format!("no volume with a size was found for {}", folder.display()),
                    )
                })?;
                monitor::disk_report(volume, thresholds(parameters, 20, 10)).map_err(failed)
            }
        }
    }
}

impl ActionHandler for Monitor {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    /// The critical threshold is beyond the warning one.
    fn validate(&self, parameters: &ActionParameters) -> Vec<ParameterError> {
        let (Some(warning), Some(critical)) =
            (parameters.integer(WARNING), parameters.integer(CRITICAL))
        else {
            return Vec::new();
        };
        let (ordered, reason) = if self.metric == Metric::Disk {
            (
                critical <= warning,
                "must not be above the warning threshold",
            )
        } else {
            (
                critical >= warning,
                "must not be below the warning threshold",
            )
        };
        if ordered {
            Vec::new()
        } else {
            vec![ParameterError::Invalid {
                key: CRITICAL.into(),
                reason: reason.into(),
            }]
        }
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        outcome(self.measure(parameters, context).map(|report| {
            report.data.into_iter().fold(
                ActionResult::success(report.message),
                |result, (key, value)| result.with_data(key, value),
            )
        }))
    }

    /// Every key shows its value, read at most every
    /// [`STATE_INTERVAL`](monitor::STATE_INTERVAL), a disk key's every
    /// [`DISK_STATE_INTERVAL`](monitor::DISK_STATE_INTERVAL).
    fn state_policy(&self, _parameters: &ActionParameters) -> Option<RefreshPolicy> {
        Some(RefreshPolicy::every(if self.metric == Metric::Disk {
            monitor::DISK_STATE_INTERVAL
        } else {
            monitor::STATE_INTERVAL
        }))
    }

    fn button_state(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<ButtonState, StateError> {
        Ok(self.measure(parameters, context)?.state)
    }
}

#[cfg(test)]
mod tests;
