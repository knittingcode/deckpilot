//! The capability operations of plugin API 1.9's privileged kinds
//! (`docs/marketplace/module-migration.md` §7, X1 to X9): resource handles
//! (`resource.resolve`, `resource.open`), brokered `git` and `docker`
//! (`tool.run`), the URL of the invocation's own parameter
//! (`url.openParam`), the project context (`project.current`,
//! `project.list`, `project.select`, `project.cycle`) and the profile read
//! (`profile.read`); and plugin API 1.13's `repository.open`, which opens
//! a repository of a project in its IDE.
//!
//! Only first-party plugins shipped inside the app may be granted the
//! first four (the publisher gate, X12); `profile.read` is the existing
//! `profile` kind of every publisher. The broker decides each call against
//! the current grants and the run's origin; the agent carries out what it
//! allows. A guest never names a path, an executable, an environment, a URL
//! or another plugin: only a parameter key, a role, an opaque handle or a
//! project id.
//!
//! Added compatibly within ABI 1: a guest built before them never sends
//! them, and a host or agent that predates them refuses the unknown op.

use serde::{Deserialize, Serialize};

use crate::capability::RequestError;

/// Characters of a resource handle: 128 random bits as lowercase hex.
pub const HANDLE_LEN: usize = 32;
/// Longest parameter key (the manifest's camel keys).
pub const MAX_PARAM_KEY: usize = 32;
/// Longest project role: a role is any name the user gave a project's
/// resource (the core requires only that it is not blank), and the
/// built-ins took role settings of up to 1,024 characters
/// (`composeRole`, `repositoryRole`).
pub const MAX_ROLE: usize = 1024;
/// Longest project id.
pub const MAX_PROJECT_ID: usize = 64;
/// Most resource kinds one call may accept.
pub const MAX_RESOURCE_KINDS: usize = 4;
/// Most arguments of one `tool.run`.
pub const MAX_TOOL_ARGS: usize = 32;
/// Longest argument of `tool.run`, in bytes.
pub const MAX_TOOL_ARG: usize = 1024;
/// Longest time limit of `tool.run` (the docker `timeoutSeconds` maximum).
pub const MAX_TOOL_TIMEOUT_MS: u32 = 1_800_000;
/// Highest line or column of `resource.open`.
pub const MAX_POSITION: u32 = 1_000_000;
/// Highest `index` of `url.openParam` (a `lines` parameter of at most 10).
pub const MAX_URL_PARAM_INDEX: u32 = 9;
/// Longest relative `path` of `resource.open`, in bytes (the built-in
/// workspace module's `path` parameter).
pub const MAX_OPEN_PATH: usize = 1024;

/// Longest repository key (the core's `^[a-z][a-z0-9_]{0,31}$`).
pub const MAX_REPOSITORY_KEY: usize = 32;

/// The kinds of machine resource (the manifest's `resource.kinds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    Directory,
    File,
    Application,
    DockerEnvironment,
    /// A web address the user bound (a project's URL role). Only
    /// `resource.resolve` by role yields it, and only `resource.open`
    /// opens it, in the default browser (X4); the guest never sees the
    /// address.
    Url,
}

/// `resource.resolve`: one handle for an action parameter or a role of
/// the run's project (X2). Exactly one of `param` and `role`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceResolve {
    /// A `resource` parameter of the invoked action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param: Option<String>,
    /// A role of the project (`repository`, `compose`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// A project of the active profile; the run's project when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub kinds: Vec<ResourceKind>,
}

/// The `ok` value of `resource.resolve`. Unknown fields are **ignored**
/// (host to guest only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceHandle {
    /// Opaque, valid for this invocation of this plugin only.
    pub handle: String,
    pub kind: ResourceKind,
    /// The binding's name, which the user chose.
    pub label: String,
    /// The bound path, only with the `resources:paths` grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
}

/// The editor argument plans `resource.open` can use (X4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditorPlan {
    Vscode,
    Cursor,
    Jetbrains,
    Zed,
    Sublime,
    Other,
}

/// A line and optional column, both from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

/// `resource.open`: a bound location, optionally in a bound application
/// (X4). The answer is `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceOpen {
    pub handle: String,
    /// A file or folder inside the folder of `handle` (a `directory`
    /// handle only), relative to it: `/`-separated names, never absolute,
    /// never `..`. The agent opens it only when it exists and, by name
    /// and by where links lead, stays inside the binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// A handle of kind `application`; the system's default handler when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<EditorPlan>,
}

/// `repository.open` (plugin API 1.13): opens a repository of a project
/// in the IDE the user chose for it (the repository's, else the
/// project's default, else the system's handler for folders). Exactly one
/// of `repository` (a key, looked up in that project only, never in
/// another) and `repositoryId`. The project is `projectId` (a project of
/// the active profile), else the run's project, else the active one. The
/// guest names no path, no program and no argument: the folder is the
/// repository's machine binding, the program and its arguments the
/// user's IDE settings. Needs `resources:open` and a run the user
/// started, like `resource.open`. The answer is [`RepositoryOpened`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryOpen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The repository's key in the project (`www`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// The repository's stable id (a UUID).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    /// A folder inside the repository's, relative to it, in place of the
    /// repository's working directory: `/`-separated names, never
    /// absolute, never `..`. The agent opens it only when it exists and,
    /// by name and by where links lead, stays inside the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// The kind of IDE a repository opened in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IdeKind {
    Phpstorm,
    Vscode,
    /// The system's default handler for folders.
    System,
    /// A kind a newer agent knows and this guest does not.
    #[serde(other)]
    Other,
}

/// The `ok` value of `repository.open`: which project and repository
/// opened, and in which kind of IDE. Never a path or a program. Unknown
/// fields are **ignored** (host to guest only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryOpened {
    pub project_id: String,
    pub project_key: String,
    pub project_name: String,
    pub repository_id: String,
    pub repository_key: String,
    pub repository_name: String,
    pub ide: IdeKind,
}

/// The executables of `tool.run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Git,
    Docker,
}

impl Tool {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Docker => "docker",
        }
    }
}

/// `tool.run`: the user's own `git` or `docker` with an argument array,
/// in the directory of a resource handle (X3). The host checks the array
/// against its policy, prepends its fixed prefix, sets the environment and
/// the executable; the guest never does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolRun {
    pub tool: Tool,
    /// The subcommand first, then its options and positionals. Never a
    /// shell string.
    pub args: Vec<String>,
    /// A handle of kind `directory` (or `file` for a compose file). Absent
    /// only for docker's commands that read no folder (`ps`, `logs` of a
    /// container, `version`, `context show`, `compose version`): the
    /// agent runs them in an empty folder of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u32>,
}

/// The sub-grant a `tool.run` needs besides `tools:<tool>`: the coarse
/// classification the broker checks before the host's full policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolAccess {
    /// `tools:<tool>`.
    Read,
    /// `tools:git:network` (`ls-remote`).
    Network,
    /// `tools:docker:modify` (start, stop, restart, compose up, down,
    /// restart).
    Modify,
}

impl ToolRun {
    /// The subcommand: the first argument, and for `docker compose` the
    /// second too (`compose up`). `None` when the array starts with an
    /// option, which only the host sets.
    pub fn subcommand(&self) -> Option<String> {
        let first = self.args.first()?;
        if first.starts_with('-') {
            return None;
        }
        match (self.tool, first.as_str(), self.args.get(1)) {
            (Tool::Docker, "compose" | "context", Some(second)) if !second.starts_with('-') => {
                Some(format!("{first} {second}"))
            }
            _ => Some(first.clone()),
        }
    }

    /// Which grant the run needs: `ls-remote` the network one, docker's
    /// state changes the modify one, everything else the read one. `None`
    /// when there is no subcommand.
    pub fn access(&self) -> Option<ToolAccess> {
        let subcommand = self.subcommand()?;
        Some(match (self.tool, subcommand.as_str()) {
            (Tool::Git, "ls-remote") => ToolAccess::Network,
            (
                Tool::Docker,
                "start" | "stop" | "restart" | "compose up" | "compose down" | "compose restart",
            ) => ToolAccess::Modify,
            _ => ToolAccess::Read,
        })
    }
}

/// The `ok` value of `tool.run`. Unknown fields are **ignored**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutput {
    /// The exit status; `None` when the process was stopped.
    #[serde(default)]
    pub exit: Option<i32>,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    /// Output over the cap was cut.
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub duration_ms: u64,
}

/// `url.openParam`: opens the literal http or https URL the user stored in
/// the invocation's own parameter `param` (line `index` of a `lines`
/// parameter). The plugin never passes a URL (X5). The answer is `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenUrlParam {
    pub param: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

/// `project.select`: makes a project of the active profile the active one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSelect {
    pub id: String,
}

/// Which way `project.cycle` goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CycleDirection {
    Next,
    Previous,
}

/// `project.cycle`: the next or previous project of the active profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCycle {
    pub direction: CycleDirection,
    /// Past the last project, start again at the first (the default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<bool>,
}

/// A project as plugins see it: no bindings, no paths. Unknown fields are
/// **ignored**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub id: String,
    pub key: String,
    pub name: String,
}

/// The `ok` value of `project.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProjectList {
    #[serde(default)]
    pub projects: Vec<ProjectInfo>,
}

/// The `ok` value of `profile.read` (X9): the profile's name with the
/// `profile` scope, the active project with the `project` scope (`None`
/// without one). Never layouts, other profiles, bindings or paths.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProfileInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInfo>,
}

/// Whether `handle` has the shape of a handle (it says nothing about
/// whether it is live: only the agent's invocation table does).
pub fn is_handle(handle: &str) -> bool {
    handle.len() == HANDLE_LEN
        && handle
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A relative path inside a bound folder: names separated by `/`, none
/// empty, `.` or `..`, no backslash, colon or control character, not
/// absolute. The agent checks it again where it resolves it.
fn is_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|name| !name.is_empty() && name != "." && name != "..")
}

/// A parameter key or role: a lowercase letter, then letters and digits.
pub fn is_param_key(key: &str) -> bool {
    let mut chars = key.chars();
    key.len() <= MAX_PARAM_KEY
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_alphanumeric())
}

/// A project role as the core stores it: not blank, no control
/// character, at most [`MAX_ROLE`] bytes. It only names an entry of the
/// project's role map, never a path or a binding.
pub fn is_role(role: &str) -> bool {
    !role.trim().is_empty() && role.len() <= MAX_ROLE && !role.chars().any(char::is_control)
}

fn is_project_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PROJECT_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl ResourceResolve {
    pub(crate) fn validate(&self) -> Result<(), RequestError> {
        match (&self.param, &self.role) {
            (Some(key), None) if is_param_key(key) => {}
            (None, Some(role)) if is_role(role) => {}
            (Some(_), None) => return Err(RequestError::Invalid("param")),
            (None, Some(_)) => return Err(RequestError::Invalid("role")),
            _ => return Err(RequestError::Invalid("param or role")),
        }
        if self
            .project_id
            .as_deref()
            .is_some_and(|id| !is_project_id(id))
        {
            return Err(RequestError::Invalid("projectId"));
        }
        if self.kinds.is_empty() || self.kinds.len() > MAX_RESOURCE_KINDS {
            return Err(RequestError::TooLarge("kinds"));
        }
        let mut seen = self.kinds.clone();
        seen.sort_unstable();
        seen.dedup();
        if seen.len() != self.kinds.len() {
            return Err(RequestError::Invalid("kinds"));
        }
        Ok(())
    }
}

impl ResourceOpen {
    pub(crate) fn validate(&self) -> Result<(), RequestError> {
        if !is_handle(&self.handle) || self.with.as_deref().is_some_and(|h| !is_handle(h)) {
            return Err(RequestError::Invalid("handle"));
        }
        if let Some(path) = &self.path {
            if path.len() > MAX_OPEN_PATH {
                return Err(RequestError::TooLarge("path"));
            }
            if !is_relative_path(path) {
                return Err(RequestError::Invalid("path"));
            }
        }
        if let Some(position) = self.position {
            let in_range = |n: u32| (1..=MAX_POSITION).contains(&n);
            if !in_range(position.line) || position.column.is_some_and(|c| !in_range(c)) {
                return Err(RequestError::Invalid("position"));
            }
        }
        Ok(())
    }
}

/// A repository key as the core stores it: a lowercase letter, then
/// lowercase letters, digits and `_`, at most [`MAX_REPOSITORY_KEY`].
pub fn is_repository_key(key: &str) -> bool {
    let mut chars = key.chars();
    key.len() <= MAX_REPOSITORY_KEY
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A UUID in its hyphenated form (`8-4-4-4-12` hex digits).
fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

impl RepositoryOpen {
    pub(crate) fn validate(&self) -> Result<(), RequestError> {
        match (&self.repository, &self.repository_id) {
            (Some(key), None) if is_repository_key(key) => {}
            (None, Some(id)) if is_uuid(id) => {}
            (Some(_), None) => return Err(RequestError::Invalid("repository")),
            (None, Some(_)) => return Err(RequestError::Invalid("repositoryId")),
            _ => return Err(RequestError::Invalid("repository or repositoryId")),
        }
        if self
            .project_id
            .as_deref()
            .is_some_and(|id| !is_project_id(id))
        {
            return Err(RequestError::Invalid("projectId"));
        }
        if let Some(path) = &self.path {
            if path.len() > MAX_OPEN_PATH {
                return Err(RequestError::TooLarge("path"));
            }
            if !is_relative_path(path) {
                return Err(RequestError::Invalid("path"));
            }
        }
        Ok(())
    }
}

impl ToolRun {
    pub(crate) fn validate(&self) -> Result<(), RequestError> {
        if self.args.is_empty() || self.args.len() > MAX_TOOL_ARGS {
            return Err(RequestError::TooLarge("args"));
        }
        if self
            .args
            .iter()
            .any(|a| a.is_empty() || a.len() > MAX_TOOL_ARG || a.chars().any(char::is_control))
        {
            return Err(RequestError::Invalid("args"));
        }
        if self.cwd.as_deref().is_some_and(|cwd| !is_handle(cwd)) {
            return Err(RequestError::Invalid("cwd"));
        }
        if self
            .timeout_ms
            .is_some_and(|t| t == 0 || t > MAX_TOOL_TIMEOUT_MS)
        {
            return Err(RequestError::TooLarge("timeoutMs"));
        }
        Ok(())
    }
}

impl OpenUrlParam {
    pub(crate) fn validate(&self) -> Result<(), RequestError> {
        if !is_param_key(&self.param) {
            return Err(RequestError::Invalid("param"));
        }
        if self.index.is_some_and(|i| i > MAX_URL_PARAM_INDEX) {
            return Err(RequestError::TooLarge("index"));
        }
        Ok(())
    }
}

impl ProjectSelect {
    pub(crate) fn validate(&self) -> Result<(), RequestError> {
        if is_project_id(&self.id) {
            Ok(())
        } else {
            Err(RequestError::Invalid("id"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CapabilityRequest;

    const HANDLE: &str = "0123456789abcdef0123456789abcdef";

    fn parse(json: &str) -> Result<CapabilityRequest, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn every_op_round_trips() {
        let cases = [
            (
                "resource.resolve",
                r#"{"op":"resource.resolve","args":{"role":"repository","kinds":["directory"]}}"#.to_owned(),
            ),
            (
                "resource.resolve",
                r#"{"op":"resource.resolve","args":{"param":"compose","projectId":"3f1c-aa","kinds":["file","directory"]}}"#.to_owned(),
            ),
            (
                "resource.open",
                format!(
                    r#"{{"op":"resource.open","args":{{"handle":"{HANDLE}","with":"{HANDLE}","position":{{"line":12,"column":4}},"editor":"vscode"}}}}"#
                ),
            ),
            (
                "resource.open",
                format!(
                    r#"{{"op":"resource.open","args":{{"handle":"{HANDLE}","path":"src/main.rs","with":"{HANDLE}","editor":"zed"}}}}"#
                ),
            ),
            (
                "tool.run",
                format!(
                    r#"{{"op":"tool.run","args":{{"tool":"git","args":["status","--porcelain=v2","--branch","-z"],"cwd":"{HANDLE}","timeoutMs":10000}}}}"#
                ),
            ),
            (
                "tool.run",
                r#"{"op":"tool.run","args":{"tool":"docker","args":["ps","--all"]}}"#.to_owned(),
            ),
            (
                "url.openParam",
                r#"{"op":"url.openParam","args":{"param":"urls","index":3}}"#.to_owned(),
            ),
            ("project.current", r#"{"op":"project.current","args":{}}"#.to_owned()),
            ("project.list", r#"{"op":"project.list","args":{}}"#.to_owned()),
            (
                "project.select",
                r#"{"op":"project.select","args":{"id":"7d9e2b1c-0000-4000-8000-000000000001"}}"#.to_owned(),
            ),
            (
                "project.cycle",
                r#"{"op":"project.cycle","args":{"direction":"previous","wrap":false}}"#.to_owned(),
            ),
            ("profile.read", r#"{"op":"profile.read","args":{}}"#.to_owned()),
            (
                "repository.open",
                r#"{"op":"repository.open","args":{"repository":"www"}}"#.to_owned(),
            ),
            (
                "repository.open",
                r#"{"op":"repository.open","args":{"projectId":"7d9e2b1c-0000-4000-8000-000000000001","repositoryId":"0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f60","path":"web/app"}}"#.to_owned(),
            ),
        ];
        for (op, json) in cases {
            let request = parse(&json).unwrap_or_else(|e| panic!("{op}: {e}"));
            assert_eq!(request.op(), op);
            request.validate().unwrap_or_else(|e| panic!("{op}: {e}"));
            let back = serde_json::to_string(&request).unwrap();
            assert_eq!(parse(&back).unwrap(), request, "{op}");
            let original: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&back).unwrap(),
                original,
                "{op}"
            );
        }
    }

    #[test]
    fn no_request_names_a_path_an_executable_a_url_or_a_plugin() {
        for json in [
            r#"{"op":"resource.resolve","args":{"role":"repository","kinds":["directory"],"path":"/etc"}}"#.to_owned(),
            format!(r#"{{"op":"tool.run","args":{{"tool":"git","args":["status"],"cwd":"{HANDLE}","env":{{"GIT_SSH":"x"}}}}}}"#),
            format!(r#"{{"op":"tool.run","args":{{"tool":"git","args":["status"],"cwd":"{HANDLE}","executable":"/bin/sh"}}}}"#),
            format!(r#"{{"op":"tool.run","args":{{"tool":"bash","args":["-c","x"],"cwd":"{HANDLE}"}}}}"#),
            format!(r#"{{"op":"tool.run","args":{{"tool":"git","args":"status -z","cwd":"{HANDLE}"}}}}"#),
            r#"{"op":"url.openParam","args":{"param":"urls","url":"https://evil.example"}}"#.to_owned(),
            r#"{"op":"project.select","args":{"id":"a","plugin":"other.plugin"}}"#.to_owned(),
            r#"{"op":"project.current","args":{"profile":"other"}}"#.to_owned(),
            r#"{"op":"process.exec","args":{"argv":["git"]}}"#.to_owned(),
            r#"{"op":"repository.open","args":{"repository":"www","folder":"/etc"}}"#.to_owned(),
            r#"{"op":"repository.open","args":{"repository":"www","program":"/bin/sh"}}"#.to_owned(),
            r#"{"op":"repository.open","args":{"repository":"www","args":["--x"]}}"#.to_owned(),
            r#"{"op":"repository.open","args":{"repository":"www","ide":"vscode"}}"#.to_owned(),
            r#"{"op":"repository.open","args":{"repository":"www","plugin":"other.plugin"}}"#.to_owned(),
        ] {
            assert!(parse(&json).is_err(), "{json}");
        }
    }

    #[test]
    fn requests_are_bounded() {
        let run = |args: Vec<String>, cwd: &str, timeout_ms: Option<u32>| {
            CapabilityRequest::ToolRun(ToolRun {
                tool: Tool::Git,
                args,
                cwd: Some(cwd.into()),
                timeout_ms,
            })
            .validate()
        };
        let status = || vec!["status".to_owned()];
        assert!(run(status(), HANDLE, Some(10_000)).is_ok());
        assert!(run(vec![], HANDLE, None).is_err());
        assert!(run(vec!["x".into(); MAX_TOOL_ARGS + 1], HANDLE, None).is_err());
        assert!(run(vec!["a\nb".into()], HANDLE, None).is_err());
        assert!(run(vec![String::new()], HANDLE, None).is_err());
        assert!(run(vec!["x".repeat(MAX_TOOL_ARG + 1)], HANDLE, None).is_err());
        for cwd in [
            "/home/me/repo",
            "",
            "0123456789ABCDEF0123456789ABCDEF",
            "../x",
        ] {
            assert!(run(status(), cwd, None).is_err(), "{cwd}");
        }
        // Without a handle: the agent decides whether the command may run
        // in its own empty folder.
        let unbound = ToolRun {
            tool: Tool::Docker,
            args: vec!["ps".into()],
            cwd: None,
            timeout_ms: None,
        };
        assert!(CapabilityRequest::ToolRun(unbound).validate().is_ok());
        assert!(run(status(), HANDLE, Some(0)).is_err());
        assert!(run(status(), HANDLE, Some(MAX_TOOL_TIMEOUT_MS + 1)).is_err());

        let resolve = |param: Option<&str>, role: Option<&str>, kinds: Vec<ResourceKind>| {
            CapabilityRequest::ResourceResolve(ResourceResolve {
                param: param.map(str::to_owned),
                role: role.map(str::to_owned),
                project_id: None,
                kinds,
            })
            .validate()
        };
        let dir = || vec![ResourceKind::Directory];
        assert!(resolve(Some("repo"), None, dir()).is_ok());
        assert!(resolve(None, None, dir()).is_err());
        assert!(resolve(Some("repo"), Some("repository"), dir()).is_err());
        assert!(resolve(Some("../etc"), None, dir()).is_err());
        // A role is the user's name for a project resource, as the core
        // and the built-ins take it: up to 1,024 characters, not blank.
        assert!(resolve(None, Some("docker-compose"), dir()).is_ok());
        assert!(resolve(None, Some(&"r".repeat(MAX_ROLE)), dir()).is_ok());
        assert!(resolve(None, Some(&"r".repeat(MAX_ROLE + 1)), dir()).is_err());
        assert!(resolve(None, Some(" "), dir()).is_err());
        assert!(resolve(None, Some("a\nb"), dir()).is_err());
        assert!(resolve(Some("repo"), None, vec![]).is_err());
        assert!(
            resolve(
                Some("repo"),
                None,
                vec![ResourceKind::File, ResourceKind::File]
            )
            .is_err()
        );

        let open = |position: Option<Position>| {
            CapabilityRequest::ResourceOpen(ResourceOpen {
                handle: HANDLE.into(),
                path: None,
                with: None,
                position,
                editor: None,
            })
            .validate()
        };
        let open_path = |path: &str| {
            CapabilityRequest::ResourceOpen(ResourceOpen {
                handle: HANDLE.into(),
                path: Some(path.into()),
                with: None,
                position: None,
                editor: None,
            })
            .validate()
        };
        for inside in [
            "src/main.rs",
            "README.md",
            "-rf",
            "a b/c.txt",
            ".github/x.yml",
        ] {
            assert!(open_path(inside).is_ok(), "{inside}");
        }
        for outside in [
            "",
            "/etc/passwd",
            "../secret",
            "src/../../x",
            "./src",
            "src//x",
            "src/",
            "C:/x",
            "src\\x",
            "a\nb",
        ] {
            assert!(open_path(outside).is_err(), "{outside:?}");
        }
        assert!(open_path(&"a".repeat(MAX_OPEN_PATH + 1)).is_err());
        assert!(
            open(Some(Position {
                line: 1,
                column: Some(MAX_POSITION)
            }))
            .is_ok()
        );
        assert!(
            open(Some(Position {
                line: 0,
                column: None
            }))
            .is_err()
        );
        assert!(
            open(Some(Position {
                line: 1,
                column: Some(MAX_POSITION + 1)
            }))
            .is_err()
        );

        let repository = |key: Option<&str>, id: Option<&str>, project: Option<&str>| {
            CapabilityRequest::RepositoryOpen(RepositoryOpen {
                project_id: project.map(str::to_owned),
                repository: key.map(str::to_owned),
                repository_id: id.map(str::to_owned),
                path: None,
            })
            .validate()
        };
        const ID: &str = "0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f60";
        for key in [
            "www",
            "cms",
            "scripts",
            "a",
            "web_2",
            &"a".repeat(MAX_REPOSITORY_KEY),
        ] {
            assert!(repository(Some(key), None, None).is_ok(), "{key}");
        }
        for key in [
            "",
            "WWW",
            "2www",
            "_www",
            "w-w",
            "w w",
            "../www",
            "www/x",
            &"a".repeat(MAX_REPOSITORY_KEY + 1),
        ] {
            assert!(repository(Some(key), None, None).is_err(), "{key:?}");
        }
        assert!(repository(None, Some(ID), None).is_ok());
        assert!(repository(None, Some(&ID.to_uppercase()), Some("p-1")).is_ok());
        for id in [
            "",
            "www",
            "0f3a6c2e91b44d7e8a552c1d9e4b7f60",
            "0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f6g",
            "0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f600",
        ] {
            assert!(repository(None, Some(id), None).is_err(), "{id:?}");
        }
        // Exactly one of the two.
        assert!(repository(None, None, None).is_err());
        assert!(repository(Some("www"), Some(ID), None).is_err());
        assert!(repository(Some("www"), None, Some("a/b")).is_err());
        assert!(repository(Some("www"), None, Some(&"a".repeat(MAX_PROJECT_ID + 1))).is_err());
        let repository_path = |path: &str| {
            CapabilityRequest::RepositoryOpen(RepositoryOpen {
                project_id: None,
                repository: Some("www".into()),
                repository_id: None,
                path: Some(path.into()),
            })
            .validate()
        };
        assert!(repository_path("web/app").is_ok());
        assert!(repository_path("Projekty źródła/WWW").is_ok());
        for outside in [
            "",
            "/etc",
            "../x",
            "a/../../b",
            "./a",
            "a//b",
            "C:/x",
            "a\\b",
            "a\nb",
        ] {
            assert!(repository_path(outside).is_err(), "{outside:?}");
        }
        assert!(repository_path(&"a".repeat(MAX_OPEN_PATH + 1)).is_err());

        let param = |index| {
            CapabilityRequest::OpenUrlParam(OpenUrlParam {
                param: "urls".into(),
                index,
            })
            .validate()
        };
        assert!(param(Some(MAX_URL_PARAM_INDEX)).is_ok());
        assert!(param(Some(MAX_URL_PARAM_INDEX + 1)).is_err());
        let select =
            |id: &str| CapabilityRequest::ProjectSelect(ProjectSelect { id: id.into() }).validate();
        assert!(select("").is_err());
        assert!(select("a/b").is_err());
        assert!(select(&"a".repeat(MAX_PROJECT_ID + 1)).is_err());
    }

    #[test]
    fn the_broker_knows_which_sub_grant_a_run_needs() {
        let run = |tool, args: &[&str]| ToolRun {
            tool,
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: Some(HANDLE.into()),
            timeout_ms: None,
        };
        assert_eq!(
            run(Tool::Git, &["status", "-z"]).access(),
            Some(ToolAccess::Read)
        );
        assert_eq!(
            run(Tool::Git, &["ls-remote", "--", "origin"]).access(),
            Some(ToolAccess::Network)
        );
        assert_eq!(
            run(Tool::Git, &["-c", "core.sshCommand=x", "status"]).access(),
            None
        );
        assert_eq!(
            run(Tool::Docker, &["ps", "--all"]).access(),
            Some(ToolAccess::Read)
        );
        for modify in [
            &["compose", "up", "--detach"][..],
            &["compose", "down"],
            &["stop", "--", "web"],
        ] {
            assert_eq!(
                run(Tool::Docker, modify).access(),
                Some(ToolAccess::Modify),
                "{modify:?}"
            );
        }
        assert_eq!(
            run(Tool::Docker, &["compose", "logs"])
                .subcommand()
                .as_deref(),
            Some("compose logs")
        );
        assert_eq!(run(Tool::Docker, &["--host", "x", "ps"]).access(), None);
    }

    #[test]
    fn replies_tolerate_additions() {
        let handle: ResourceHandle = serde_json::from_str(&format!(
            r#"{{"handle":"{HANDLE}","kind":"directory","label":"Shop","later":1}}"#
        ))
        .unwrap();
        assert_eq!(handle.display_path, None);
        let output: ToolOutput =
            serde_json::from_str(r#"{"exit":0,"stdout":"ok","later":true}"#).unwrap();
        assert_eq!(output.exit, Some(0));
        assert!(!output.truncated);
        let profile: ProfileInfo = serde_json::from_str(r#"{"profile":"Work"}"#).unwrap();
        assert_eq!(profile.project, None);
        let list: ProjectList = serde_json::from_str(
            r#"{"projects":[{"id":"a","key":"SHOP","name":"Shop","bindings":[]}]}"#,
        )
        .unwrap();
        assert_eq!(list.projects[0].key, "SHOP");
        let opened: RepositoryOpened = serde_json::from_str(
            r#"{"projectId":"p","projectKey":"PLG","projectName":"PLG","repositoryId":"r",
                "repositoryKey":"www","repositoryName":"WWW","ide":"phpstorm","later":1}"#,
        )
        .unwrap();
        assert_eq!(opened.ide, IdeKind::Phpstorm);
        let opened: RepositoryOpened = serde_json::from_str(
            r#"{"projectId":"p","projectKey":"PLG","projectName":"PLG","repositoryId":"r",
                "repositoryKey":"www","repositoryName":"WWW","ide":"zed"}"#,
        )
        .unwrap();
        assert_eq!(opened.ide, IdeKind::Other);
        assert_eq!(
            serde_json::to_value(IdeKind::Vscode).unwrap(),
            serde_json::json!("vscode")
        );
    }
}
