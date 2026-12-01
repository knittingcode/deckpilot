//! The IDE a repository opens in (`docs/data-model.md`, "Repositories"):
//! its settings ([`IdeSettings`]), finding an installed IDE on this
//! computer ([`detect`]), and the program and arguments that open a
//! repository folder in it ([`plan`]).
//!
//! A plan is a [`LaunchPlan`]: one program and its arguments, never a
//! shell. The folder is always the last argument (or, for a macOS
//! application bundle, the file `open -a` hands to it), so no user text is
//! ever parsed by a command interpreter. Batch files (`.bat`, `.cmd`) are
//! refused as executables: Windows runs them through `cmd.exe`, which
//! parses the arguments again.
//!
//! Detection looks at a fixed, short list of places per system and lists
//! at most a few directories one or two levels deep; it never walks a
//! disk. Every place comes from an [`IdeEnvironment`], so tests point it
//! at temporary folders and never find (or start) a real IDE.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Os;
use crate::launch::{self, LaunchError, LaunchPlan, OpenTarget};

/// Most arguments an IDE is given before the folder.
pub const MAX_IDE_ARGS: usize = 16;

/// Longest IDE argument, in characters.
pub const MAX_IDE_ARG_CHARS: usize = 1024;

/// Longest executable path, in characters.
pub const MAX_IDE_EXECUTABLE_CHARS: usize = 4096;

/// Longest unknown IDE kind name, in characters.
pub const MAX_IDE_KIND_CHARS: usize = 64;

/// Longest relative working directory, in characters.
pub const MAX_WORKING_DIRECTORY_CHARS: usize = 1024;

/// Entries listed per directory while detecting; a directory with more is
/// read only this far.
const MAX_LISTED_ENTRIES: usize = 512;

/// Which IDE opens a repository.
///
/// Stored as its name. A name this build does not know (written by a
/// newer DeckPilot, or by hand) is kept as [`IdeKind::Unknown`]: it reads
/// and writes back unchanged and opens like [`IdeKind::System`], so one
/// unknown name never makes a profile unreadable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum IdeKind {
    /// `JetBrains` `PhpStorm` (`phpstorm`).
    PhpStorm,
    /// Visual Studio Code (`vscode`).
    VsCode,
    /// The folder is opened the way the system opens folders (Finder,
    /// the file manager, Explorer) (`system`).
    #[default]
    System,
    /// A name this build does not know, as it was stored.
    Unknown(String),
}

impl IdeKind {
    /// Every known kind, in the order a picker shows them.
    pub const ALL: [Self; 3] = [Self::System, Self::PhpStorm, Self::VsCode];

    /// The kind's name as stored: `phpstorm`, `vscode`, `system`, or the
    /// unknown name.
    pub fn as_str(&self) -> &str {
        match self {
            Self::PhpStorm => "phpstorm",
            Self::VsCode => "vscode",
            Self::System => "system",
            Self::Unknown(name) => name,
        }
    }

    /// The known kind named `value`, if any.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The kind named `value`, [`IdeKind::Unknown`] when it is not known.
    pub fn from_name(value: &str) -> Self {
        Self::parse(value).unwrap_or_else(|| Self::Unknown(value.to_owned()))
    }

    /// Whether the folder opens with the system's handler: the system
    /// kind, and an unknown one.
    pub fn opens_like_system(&self) -> bool {
        matches!(self, Self::System | Self::Unknown(_))
    }

    /// The macOS bundle identifiers of the IDE, the stable one first.
    pub fn bundle_ids(&self) -> &'static [&'static str] {
        match self {
            Self::PhpStorm => &["com.jetbrains.PhpStorm", "com.jetbrains.PhpStorm-EAP"],
            Self::VsCode => &["com.microsoft.VSCode"],
            Self::System | Self::Unknown(_) => &[],
        }
    }
}

impl From<String> for IdeKind {
    fn from(value: String) -> Self {
        match Self::parse(&value) {
            Some(kind) => kind,
            None => Self::Unknown(value),
        }
    }
}

impl From<IdeKind> for String {
    fn from(value: IdeKind) -> Self {
        match value {
            IdeKind::Unknown(name) => name,
            known => known.as_str().to_owned(),
        }
    }
}

impl fmt::Display for IdeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The IDE of a repository (or a project's default).
///
/// `executable` is where the IDE is on this computer, when detection
/// should not decide. `args` are passed as separate arguments before the
/// folder; nothing splits or interprets them. Both are machine-local:
/// exports leave them out and imports drop them
/// ([`IdeSettings::portable`]), so an imported file never decides what
/// runs or with which arguments. `kind` travels.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdeSettings {
    pub kind: IdeKind,
    /// An absolute path to an executable, or to an application bundle
    /// (`.app`) on macOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    /// At most [`MAX_IDE_ARGS`], each 1 to [`MAX_IDE_ARG_CHARS`]
    /// characters without control characters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

impl IdeSettings {
    /// Settings of `kind`, without an executable or arguments.
    pub fn new(kind: IdeKind) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }

    /// The system default: the folder opens the way the system opens it.
    pub fn system() -> Self {
        Self::new(IdeKind::System)
    }

    /// Checks the kind, the executable and the arguments.
    ///
    /// An unknown kind must be 1 to [`MAX_IDE_KIND_CHARS`] characters
    /// without control characters; any other is refused here (on save),
    /// never when reading, where it opens like [`IdeKind::System`].
    ///
    /// The executable must be absolute (on any system: `/…`, `C:\…` or a
    /// `\\server\share` path), without control characters, and not a
    /// batch file. Whether it exists is a question of this computer, not
    /// of the settings; [`plan`] answers it.
    pub fn check(&self) -> Result<(), IdeSettingsError> {
        // Reading tolerates any unknown name (it opens like `system`);
        // saving one needs it to be sane.
        if let IdeKind::Unknown(name) = &self.kind {
            let chars = name.chars().count();
            if chars == 0 || chars > MAX_IDE_KIND_CHARS || name.chars().any(char::is_control) {
                return Err(IdeSettingsError::InvalidKind);
            }
        }
        if let Some(executable) = &self.executable {
            check_executable(executable)?;
        }
        if self.args.len() > MAX_IDE_ARGS {
            return Err(IdeSettingsError::TooManyArguments);
        }
        for (index, arg) in self.args.iter().enumerate() {
            let chars = arg.chars().count();
            if chars == 0 || chars > MAX_IDE_ARG_CHARS || arg.chars().any(char::is_control) {
                return Err(IdeSettingsError::InvalidArgument { index });
            }
        }
        Ok(())
    }

    /// The settings without what is machine-local (`executable` and
    /// `args`), for an export and an import.
    #[must_use]
    pub fn portable(&self) -> Self {
        Self::new(self.kind.clone())
    }
}

/// Why an executable is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedExecutable {
    /// Empty, or longer than [`MAX_IDE_EXECUTABLE_CHARS`].
    Length,
    /// Not an absolute path.
    Relative,
    /// A control character (such as NUL or a line break).
    ControlCharacter,
    /// A `.bat` or `.cmd` file, which Windows runs through `cmd.exe`.
    BatchFile,
    /// A `:` other than the drive's (such as an alternate data stream,
    /// `run.bat::$DATA`).
    Colon,
}

impl fmt::Display for RefusedExecutable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Length => "it must be 1 to 4096 characters",
            Self::Relative => "it must be an absolute path",
            Self::ControlCharacter => "it contains a control character",
            Self::Colon => "it contains `:` outside a drive letter",
            Self::BatchFile => {
                "batch files (.bat, .cmd) are run through cmd.exe and are not allowed; choose the program itself"
            }
        })
    }
}

/// Why [`IdeSettings`] are not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum IdeSettingsError {
    #[error(
        "an unknown IDE kind must be 1 to {MAX_IDE_KIND_CHARS} characters without control characters"
    )]
    InvalidKind,
    #[error("the IDE executable is not allowed: {0}")]
    RefusedExecutable(RefusedExecutable),
    #[error("an IDE takes at most {MAX_IDE_ARGS} arguments")]
    TooManyArguments,
    #[error("IDE argument {} must be 1 to {MAX_IDE_ARG_CHARS} characters without control characters", index + 1)]
    InvalidArgument { index: usize },
}

impl IdeSettingsError {
    /// Stable code of the error, for translations (`ide.<code>`).
    pub fn code(&self) -> &'static str {
        match self {
            Self::RefusedExecutable(RefusedExecutable::BatchFile) => "batchFile",
            Self::RefusedExecutable(RefusedExecutable::Relative) => "relativeExecutable",
            Self::RefusedExecutable(_) => "invalidExecutable",
            Self::InvalidKind => "invalidKind",
            Self::TooManyArguments => "tooManyArguments",
            Self::InvalidArgument { .. } => "invalidArgument",
        }
    }
}

fn check_executable(executable: &str) -> Result<(), IdeSettingsError> {
    let refuse = |reason| Err(IdeSettingsError::RefusedExecutable(reason));
    let chars = executable.chars().count();
    if chars == 0 || chars > MAX_IDE_EXECUTABLE_CHARS {
        return refuse(RefusedExecutable::Length);
    }
    if executable.chars().any(char::is_control) {
        return refuse(RefusedExecutable::ControlCharacter);
    }
    if !is_absolute_anywhere(executable) {
        return refuse(RefusedExecutable::Relative);
    }
    // `C:` is the only `:` allowed: Windows reads a later one as an
    // alternate data stream (`run.bat::$DATA` runs `run.bat`).
    let after_drive = if executable.as_bytes().get(1) == Some(&b':') {
        &executable[2..]
    } else {
        executable
    };
    if after_drive.contains(':') {
        return refuse(RefusedExecutable::Colon);
    }
    if is_batch_file(executable) {
        return refuse(RefusedExecutable::BatchFile);
    }
    Ok(())
}

/// `/…`, `C:\…`, `C:/…` or `\\server\share…`: absolute on the system that
/// wrote it. (`\…` and `C:…` are relative to a drive or a folder.)
fn is_absolute_anywhere(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with(r"\\")
        || (bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// A `.bat` or `.cmd` file, in any case, also with trailing dots or
/// spaces (which Windows drops from a file name).
fn is_batch_file(path: &str) -> bool {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .trim_end_matches(['.', ' '])
        .to_ascii_lowercase();
    Path::new(&name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
}

/// Why a working directory is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum WorkingDirectoryError {
    #[error("the working directory must be 1 to {MAX_WORKING_DIRECTORY_CHARS} characters")]
    Length,
    #[error("the working directory must be relative to the repository folder")]
    Absolute,
    #[error("the working directory must not contain `..`, `.` or empty parts")]
    Traversal,
    #[error("a folder of the working directory must not end with `.` or a space")]
    TrailingDotOrSpace,
    #[error(
        "the working directory must use `/` between folders and contain no `\\`, `:` or control characters"
    )]
    Character,
}

/// Checks a working directory: relative to the repository folder,
/// `/`-separated, no `..` (or `.`, or empty) parts, no part ending in `.`
/// or a space (Windows drops those, so `.. ` would be `..`), no `\`, `:`
/// or control characters, no surrounding spaces, 1 to
/// [`MAX_WORKING_DIRECTORY_CHARS`] characters. It is the same on every
/// system, so it is portable.
///
/// The check is on the text: a symbolic link inside the repository folder
/// can still lead outside it, as opening the folder itself would.
pub fn check_working_directory(value: &str) -> Result<(), WorkingDirectoryError> {
    let chars = value.chars().count();
    if chars == 0 || chars > MAX_WORKING_DIRECTORY_CHARS {
        return Err(WorkingDirectoryError::Length);
    }
    if value.starts_with('/') {
        return Err(WorkingDirectoryError::Absolute);
    }
    if value.trim() != value
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':'))
    {
        return Err(WorkingDirectoryError::Character);
    }
    if value
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(WorkingDirectoryError::Traversal);
    }
    if value
        .split('/')
        .any(|part| part.ends_with('.') || part.ends_with(' '))
    {
        return Err(WorkingDirectoryError::TrailingDotOrSpace);
    }
    Ok(())
}

/// `folder` joined with a checked working directory.
pub fn join_working_directory(
    folder: &Path,
    working_directory: &str,
) -> Result<PathBuf, WorkingDirectoryError> {
    check_working_directory(working_directory)?;
    let mut path = folder.to_path_buf();
    path.extend(working_directory.split('/'));
    Ok(path)
}

/// Where detection looks, and on which system. [`IdeEnvironment::current`]
/// reads this computer's; tests build one over temporary folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdeEnvironment {
    pub os: Os,
    /// The user's home folder.
    pub home: Option<PathBuf>,
    /// The folders of `PATH`, in order (Linux).
    pub path: Vec<PathBuf>,
    /// macOS: the folders applications are installed in (`/Applications`;
    /// `~/Applications` is added from `home`).
    pub applications: Vec<PathBuf>,
    /// Linux: `/snap/bin` and `/opt`.
    pub snap_bin: Option<PathBuf>,
    pub opt: Option<PathBuf>,
    /// Windows: `%LOCALAPPDATA%`.
    pub local_app_data: Option<PathBuf>,
    /// Windows: `%ProgramFiles%`, `%ProgramW6432%`, `%ProgramFiles(x86)%`.
    pub program_files: Vec<PathBuf>,
}

impl IdeEnvironment {
    /// An environment for `os` with no places at all; tests fill in the
    /// ones they use.
    pub fn empty(os: Os) -> Self {
        Self {
            os,
            home: None,
            path: Vec::new(),
            applications: Vec::new(),
            snap_bin: None,
            opt: None,
            local_app_data: None,
            program_files: Vec::new(),
        }
    }

    /// This computer's places, from the environment. Only absolute paths
    /// are used, so a relative `PATH` entry never makes a program in the
    /// current folder an IDE.
    pub fn current() -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let os = Os::current();
        let mut environment = Self::empty(os);
        environment.home = var("HOME").or_else(|| var("USERPROFILE"));
        environment.path = std::env::var_os("PATH")
            .map(|p| {
                std::env::split_paths(&p)
                    .filter(|p| p.is_absolute())
                    .collect()
            })
            .unwrap_or_default();
        match os {
            Os::MacOs => environment.applications = vec![PathBuf::from("/Applications")],
            Os::Linux => {
                environment.snap_bin = Some(PathBuf::from("/snap/bin"));
                environment.opt = Some(PathBuf::from("/opt"));
            }
            Os::Windows => {
                environment.local_app_data = var("LOCALAPPDATA");
                let mut program_files: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432"]
                    .iter()
                    .filter_map(|name| var(name))
                    .collect();
                program_files.extend(var("ProgramFiles(x86)"));
                program_files.dedup();
                environment.program_files = program_files;
            }
            Os::Other => {}
        }
        environment
    }
}

/// Where `kind` is installed on this computer ([`IdeEnvironment::current`]).
pub fn detect(kind: &IdeKind) -> Option<PathBuf> {
    detect_in(kind, &IdeEnvironment::current())
}

/// Where `kind` is installed in `environment`: an application bundle on
/// macOS, an executable elsewhere. `None` for [`IdeKind::System`], an
/// unknown kind, and when nothing is found.
///
/// - macOS: `PhpStorm.app`, `PhpStorm EAP.app` or `Visual Studio
///   Code.app` in `/Applications`, `~/Applications` or
///   `~/Applications/JetBrains Toolbox`, else a bundle whose name starts
///   with the IDE's (such as `PhpStorm 2025.2.app`) in those folders. A
///   bundle whose `Info.plist` is text must name one of the IDE's
///   [`IdeKind::bundle_ids`].
/// - Linux: `phpstorm`/`phpstorm.sh` or `code` on `PATH`, the `JetBrains`
///   Toolbox scripts (`~/.local/share/JetBrains/Toolbox/scripts`),
///   `/snap/bin`, and `/opt/<dir>/bin/phpstorm.sh` or
///   `/opt/<dir>/<dir>/bin/phpstorm.sh`.
/// - Windows: `Code.exe` in `%LOCALAPPDATA%\Programs\Microsoft VS Code`
///   or `%ProgramFiles%\Microsoft VS Code`; `phpstorm64.exe` in
///   `%LOCALAPPDATA%\Programs\PhpStorm\bin` (Toolbox) or the newest
///   `%ProgramFiles%\JetBrains\PhpStorm*\bin`.
pub fn detect_in(kind: &IdeKind, environment: &IdeEnvironment) -> Option<PathBuf> {
    if kind.opens_like_system() {
        return None;
    }
    match environment.os {
        Os::MacOs => detect_macos(kind, environment),
        Os::Linux => detect_linux(kind, environment),
        Os::Windows => detect_windows(kind, environment),
        Os::Other => None,
    }
}

/// The names of up to [`MAX_LISTED_ENTRIES`] entries of `dir`, sorted.
fn list(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .take(MAX_LISTED_ENTRIES)
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

fn detect_macos(kind: &IdeKind, environment: &IdeEnvironment) -> Option<PathBuf> {
    let mut folders = environment.applications.clone();
    if let Some(home) = &environment.home {
        folders.push(home.join("Applications"));
        folders.push(home.join("Applications").join("JetBrains Toolbox"));
    }
    let (names, prefix): (&[&str], &str) = match kind {
        IdeKind::PhpStorm => (&["PhpStorm.app", "PhpStorm EAP.app"], "PhpStorm"),
        IdeKind::VsCode => (&["Visual Studio Code.app"], "Visual Studio Code"),
        IdeKind::System | IdeKind::Unknown(_) => return None,
    };
    let is_bundle = |path: &Path| path.is_dir() && bundle_matches(path, kind.bundle_ids());
    for folder in &folders {
        for name in names {
            let candidate = folder.join(name);
            if is_bundle(&candidate) {
                return Some(candidate);
            }
        }
    }
    for folder in &folders {
        // Newest-looking first: names sort by version.
        for name in list(folder).iter().rev() {
            if name.starts_with(prefix) && is_app_bundle(Os::MacOs, Path::new(name)) {
                let candidate = folder.join(name);
                if is_bundle(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Whether the bundle's `Info.plist` names one of `ids`. A missing or
/// binary `Info.plist` is not held against it (the name matched).
fn bundle_matches(bundle: &Path, ids: &[&str]) -> bool {
    let plist = bundle.join("Contents").join("Info.plist");
    match std::fs::read(&plist) {
        Ok(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) if text.starts_with("<?xml") || text.contains("<plist") => ids
                .iter()
                .any(|id| text.contains(&format!("<string>{id}</string>"))),
            _ => true,
        },
        Err(_) => true,
    }
}

/// A regular file that may be run: on Unix, one with an execute bit.
fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn detect_linux(kind: &IdeKind, environment: &IdeEnvironment) -> Option<PathBuf> {
    let names: &[&str] = match kind {
        IdeKind::PhpStorm => &["phpstorm", "phpstorm.sh"],
        IdeKind::VsCode => &["code"],
        IdeKind::System | IdeKind::Unknown(_) => return None,
    };
    let mut folders: Vec<PathBuf> = environment.path.clone();
    if let Some(home) = &environment.home {
        folders.push(home.join(".local/share/JetBrains/Toolbox/scripts"));
    }
    folders.extend(environment.snap_bin.clone());
    for folder in &folders {
        for name in names {
            let candidate = folder.join(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    // `/opt/<dir>/bin/phpstorm.sh` or `/opt/<dir>/<dir>/bin/phpstorm.sh`,
    // two levels and at most MAX_LISTED_ENTRIES names per level.
    if *kind == IdeKind::PhpStorm
        && let Some(opt) = &environment.opt
    {
        for first in list(opt).iter().rev() {
            let level = opt.join(first);
            let candidate = level.join("bin").join("phpstorm.sh");
            if is_executable(&candidate) {
                return Some(candidate);
            }
            for second in list(&level).iter().rev() {
                let candidate = level.join(second).join("bin").join("phpstorm.sh");
                if is_executable(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn detect_windows(kind: &IdeKind, environment: &IdeEnvironment) -> Option<PathBuf> {
    let local = environment
        .local_app_data
        .as_ref()
        .map(|d| d.join("Programs"));
    let mut candidates = Vec::new();
    match kind {
        IdeKind::VsCode => {
            candidates.extend(local.map(|d| d.join("Microsoft VS Code").join("Code.exe")));
            for program_files in &environment.program_files {
                candidates.push(program_files.join("Microsoft VS Code").join("Code.exe"));
            }
        }
        IdeKind::PhpStorm => {
            candidates.extend(local.map(|d| d.join("PhpStorm").join("bin").join("phpstorm64.exe")));
            for program_files in &environment.program_files {
                let jetbrains = program_files.join("JetBrains");
                // Newest first: `PhpStorm 2025.2` sorts after `PhpStorm 2024.3`.
                for name in list(&jetbrains).iter().rev() {
                    if name.starts_with("PhpStorm") {
                        candidates.push(jetbrains.join(name).join("bin").join("phpstorm64.exe"));
                    }
                }
            }
        }
        IdeKind::System | IdeKind::Unknown(_) => return None,
    }
    candidates.into_iter().find(|c| c.is_file())
}

/// Why a repository cannot be opened in its IDE. [`IdeError::code`] gives
/// the codes of the plugin operation `repository.open`.
#[derive(Debug, Error)]
pub enum IdeError {
    /// The repository has no folder on this computer (its resource is not
    /// bound).
    #[error("the repository has no folder on this computer")]
    Unbound,
    /// The folder (or the working directory in it) does not exist.
    #[error("the folder {} does not exist", .0.display())]
    FolderMissing(PathBuf),
    /// The bound folder is not an absolute path or is not a folder.
    #[error("the folder {} is not valid: {reason}", path.display())]
    InvalidPath { path: PathBuf, reason: &'static str },
    #[error("the working directory is not valid: {0}")]
    InvalidWorkingDirectory(#[from] WorkingDirectoryError),
    /// The IDE is not installed where DeckPilot looks, or the executable
    /// that was set does not exist.
    #[error("{} was not found on this computer{}", ide_name(kind), executable.as_ref().map(|p| format!(" ({})", p.display())).unwrap_or_default())]
    IdeNotFound {
        kind: IdeKind,
        executable: Option<PathBuf>,
    },
    #[error("the IDE executable is not allowed: {0}")]
    RefusedExecutable(RefusedExecutable),
    #[error("the IDE arguments are not valid: {0}")]
    InvalidArguments(IdeSettingsError),
    #[error(transparent)]
    Launch(#[from] LaunchError),
}

fn ide_name(kind: &IdeKind) -> &str {
    match kind {
        IdeKind::PhpStorm => "PhpStorm",
        IdeKind::VsCode => "Visual Studio Code",
        IdeKind::System => "The system's file manager",
        IdeKind::Unknown(name) => name,
    }
}

impl From<IdeSettingsError> for IdeError {
    fn from(error: IdeSettingsError) -> Self {
        match error {
            IdeSettingsError::RefusedExecutable(reason) => Self::RefusedExecutable(reason),
            other => Self::InvalidArguments(other),
        }
    }
}

impl IdeError {
    /// Stable error code (`repository-unbound`, `not-found`,
    /// `invalid-path`, `ide-not-found`), as the plugin operation
    /// `repository.open` reports it.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unbound => "repository-unbound",
            Self::FolderMissing(_) => "not-found",
            Self::InvalidPath { .. }
            | Self::InvalidWorkingDirectory(_)
            | Self::RefusedExecutable(_)
            | Self::InvalidArguments(_) => "invalid-path",
            Self::IdeNotFound { .. } => "ide-not-found",
            Self::Launch(error) => error.code(),
        }
    }
}

/// How the repository folder `folder` (its bound path, `None` when the
/// repository is unbound on this computer), or `working_directory` in it,
/// opens in the IDE `settings` name, on `environment.os`.
///
/// - [`IdeKind::System`] (and an unknown kind): the folder opens with the
///   system's default handler ([`launch::plan`]: `open`, `xdg-open`, `explorer.exe`).
/// - `PhpStorm` or VS Code: the executable that was set, else the one
///   [`detect_in`] finds, is started with the arguments and then the
///   folder as the last argument. A macOS application bundle is started
///   with `open -a <bundle> <folder>`, the arguments after `--args`;
///   macOS passes those only to an IDE that is not running yet (one that
///   runs gets the folder alone).
///
/// The settings are checked first ([`IdeSettings::check`]); the folder and
/// the executable must exist. Nothing is started.
pub fn plan(
    settings: &IdeSettings,
    folder: Option<&Path>,
    working_directory: Option<&str>,
    environment: &IdeEnvironment,
) -> Result<LaunchPlan, IdeError> {
    settings.check()?;
    let folder = folder.ok_or(IdeError::Unbound)?;
    if folder.as_os_str().is_empty() || !folder.is_absolute() {
        return Err(IdeError::InvalidPath {
            path: folder.to_path_buf(),
            reason: "it is not an absolute path",
        });
    }
    if !folder.exists() {
        return Err(IdeError::FolderMissing(folder.to_path_buf()));
    }
    if !folder.is_dir() {
        return Err(IdeError::InvalidPath {
            path: folder.to_path_buf(),
            reason: "it is not a folder",
        });
    }
    let target = match working_directory {
        Some(dir) => {
            let target = join_working_directory(folder, dir)?;
            if !target.is_dir() {
                return Err(IdeError::FolderMissing(target));
            }
            target
        }
        None => folder.to_path_buf(),
    };
    let os = environment.os;
    if settings.kind.opens_like_system() {
        return Ok(launch::plan(os, &OpenTarget::Path(target))?);
    }
    let executable = match &settings.executable {
        Some(executable) => {
            let path = PathBuf::from(executable);
            // Absolute where it is written is not enough: it must be
            // absolute here (a `C:\…` path is relative on macOS).
            if !path.is_absolute() {
                return Err(IdeError::RefusedExecutable(RefusedExecutable::Relative));
            }
            let exists = if is_app_bundle(os, &path) {
                path.is_dir()
            } else {
                is_executable(&path)
            };
            if !exists {
                return Err(IdeError::IdeNotFound {
                    kind: settings.kind.clone(),
                    executable: Some(path),
                });
            }
            path
        }
        None => detect_in(&settings.kind, environment).ok_or_else(|| IdeError::IdeNotFound {
            kind: settings.kind.clone(),
            executable: None,
        })?,
    };
    let folder_arg = target.to_string_lossy().into_owned();
    let executable_arg = executable.to_string_lossy().into_owned();
    if is_app_bundle(os, &executable) {
        // `open -a <bundle> <folder> [--args …]`.
        let mut args = vec!["-a".to_owned(), executable_arg, folder_arg];
        if !settings.args.is_empty() {
            args.push("--args".into());
            args.extend(settings.args.iter().cloned());
        }
        return Ok(LaunchPlan {
            program: "open".into(),
            args,
            wait: true,
        });
    }
    if os == Os::Other {
        return Err(LaunchError::Unsupported(
            "opening is not supported on this operating system".into(),
        )
        .into());
    }
    let mut args = settings.args.clone();
    args.push(folder_arg);
    Ok(LaunchPlan {
        program: executable_arg,
        args,
        wait: false,
    })
}

/// An application bundle on macOS (`*.app`).
fn is_app_bundle(os: Os, path: &Path) -> bool {
    os == Os::MacOs
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

#[cfg(test)]
#[path = "ide_tests.rs"]
mod tests;
