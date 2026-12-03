//! Which programs a terminal session may run (`docs/terminal.md`, "What
//! runs"), for the app and for `terminal.run` alike:
//!
//! 1. The program resolves by `system.run-command`'s rule (an absolute path
//!    or a name on `PATH`); on Windows never a batch file, judged by the
//!    file it is (a name ending in a dot or a space, which Windows ignores,
//!    is refused), and the file it is is what starts.
//! 2. **Never**, whatever the user allowed: programs that act as another
//!    user (privilege escalation: `sudo`, `su`, `doas`, `pkexec`, `runas`,
//!    `gsudo`, `osascript`, …) and container runtimes, virtual machines and
//!    namespace tools (`docker`, `podman`, `nerdctl`, `kubectl`, `wsl`, …):
//!    the scripts bridge's lists (`deckpilot_core::script_grants`), checked
//!    against the name asked for, the path found and the file it is (a
//!    link named otherwise counts as what it points to).
//! 3. Only the executables the user allowed on this computer (the
//!    `terminal` module's `executableAllowList`, absolute paths, empty by
//!    default), compared as the files they are. Adding one is the user's
//!    explicit consent.

use std::path::{Path, PathBuf};

use deckpilot_core::script_grants::{CommandClass, command_class};
use deckpilot_ipc::terminal::reason;
use deckpilot_ipc::{ErrorCode, IpcError};
use deckpilot_modules::terminal::WINDOWS_SESSIONS;

/// Beyond the scripts bridge's container runtimes: tools that run
/// programs inside containers of a cluster.
const CLUSTER_TOOLS: &[&str] = &["kubectl", "oc", "kubectl.exe", "oc.exe"];

/// What the policy says about a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Runs: the file found.
    Allowed(PathBuf),
    /// The user has not allowed it; it can be allowed.
    NotAllowed(PathBuf),
    /// Never runs.
    Denied(PathBuf, &'static str),
}

/// The file a path is, when it can be told.
fn file_of(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Why `name` may never run, if it may not.
pub fn denied(name: &str) -> Option<&'static str> {
    let file = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_lowercase();
    if CLUSTER_TOOLS.contains(&file.as_str()) {
        return Some("container runtimes and cluster tools never run in a terminal session");
    }
    match command_class(name) {
        CommandClass::Elevation => {
            Some("programs that act as another user never run in a terminal session")
        }
        CommandClass::ContainerRuntime => {
            Some("container runtimes and virtual machines never run in a terminal session")
        }
        _ => None,
    }
}

/// Whether `path` is a batch file (`.bat`, `.cmd`), which Windows runs
/// through `cmd /c` with the whole command line: judged by the name with
/// the trailing dots and spaces Windows ignores taken off.
fn batch_file(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let name = name.as_deref().unwrap_or_default();
    Path::new(name.trim_end_matches(['.', ' ']))
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
}

/// Whether the last part of `value` ends in a dot or a space, which
/// Windows drops when it opens or starts the file: `deploy.bat.` is
/// `deploy.bat`.
fn trailing_dot_or_space(value: &str) -> bool {
    let value = value.trim();
    let last = value.rsplit(['/', '\\']).next().unwrap_or(value);
    last.ends_with(['.', ' '])
}

/// The program `value` names, by the rule of `system.run-command`.
pub fn resolve(value: &str) -> Result<PathBuf, IpcError> {
    if cfg!(windows) && trailing_dot_or_space(value) {
        return Err(IpcError::new(
            ErrorCode::InvalidRequest,
            format!(
                "“{value}” ends in a dot or a space, which Windows ignores; name the program \
                 exactly"
            ),
        )
        .with_reason(reason::PROGRAM_NOT_FOUND));
    }
    let path = deckpilot_modules::system::support::program(value).map_err(|failure| {
        IpcError::new(ErrorCode::InvalidRequest, failure.message)
            .with_reason(reason::PROGRAM_NOT_FOUND)
    })?;
    if cfg!(windows) && (batch_file(&path) || batch_file(&file_of(&path))) {
        return Err(IpcError::new(
            ErrorCode::InvalidRequest,
            format!(
                "{} is a batch file, which runs through cmd; choose cmd.exe as the program \
                 and the file as its argument",
                path.display()
            ),
        )
        .with_reason(reason::PROGRAM_NOT_FOUND));
    }
    Ok(path)
}

/// What the policy says about `value` with `allowed` (absolute paths).
pub fn judge(value: &str, allowed: &[PathBuf]) -> Result<Verdict, IpcError> {
    let path = resolve(value)?;
    let file = file_of(&path);
    if let Some(denied) = hidden_characters(&path, &file) {
        return Ok(denied);
    }
    let names = [
        value.to_owned(),
        path.to_string_lossy().into_owned(),
        file.to_string_lossy().into_owned(),
    ];
    if let Some(why) = names.iter().find_map(|name| denied(name)) {
        return Ok(Verdict::Denied(file, why));
    }
    if allowed.iter().any(|entry| file_of(entry) == file) {
        // Windows starts the file it is, never another spelling of it;
        // only once terminal sessions run there (`WINDOWS_SESSIONS`): until
        // then Run Command starts the program as 0.20.0 did.
        Ok(Verdict::Allowed(if cfg!(windows) && WINDOWS_SESSIONS {
            startable(&file)
        } else {
            path
        }))
    } else {
        Ok(Verdict::NotAllowed(file))
    }
}

/// `file` (canonical) as a program path to start: without the `\\?\`
/// prefix of a plain drive path, which programs would otherwise see as
/// their own name (Windows).
fn startable(file: &Path) -> PathBuf {
    let text = file.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        // `C:\…`, short enough to need no prefix.
        Some(rest) if rest.get(1..3) == Some(":\\") && rest.len() < 260 => PathBuf::from(rest),
        _ => file.to_path_buf(),
    }
}

/// The allowed executables from the module setting: one absolute path per
/// line; anything else is ignored.
pub fn allowed_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect()
}

/// A file whose path (as found, or the file it is) holds a line break or
/// another control or invisible character never runs: allowed, it would
/// add other lines to the allow-list, or read as another file.
fn hidden_characters(path: &Path, file: &Path) -> Option<Verdict> {
    let hidden = |p: &Path| {
        p.to_string_lossy()
            .chars()
            .any(|c| c.is_control() || deckpilot_core::action::is_invisible_format(c))
    };
    (hidden(path) || hidden(file)).then(|| {
        Verdict::Denied(
            file.to_path_buf(),
            "a path with control or invisible characters never runs in a terminal session",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escalation_and_containers_are_denied_by_any_name() {
        for name in [
            "sudo",
            "/usr/bin/sudo",
            "SU",
            "doas",
            "pkexec",
            "runas.exe",
            "gsudo",
            "osascript",
            "docker",
            "/usr/local/bin/podman",
            "nerdctl",
            "kubectl",
            "oc",
            "wsl.exe",
            "qemu-system-x86_64",
            r"C:\Windows\System32\bash.exe",
            r"C:\WINDOWS\Sysnative\BASH.EXE",
            "ubuntu2204.exe",
            "ubuntu-24.04.exe",
            "debian.exe",
            "kali.exe",
            "PsExec64.exe",
            "psexec",
            "NSudoLC.exe",
        ] {
            assert!(denied(name).is_some(), "{name}");
        }
        for name in [
            "bonprix",
            "/bin/sh",
            "git",
            "cmd.exe",
            "python3",
            r"C:\Program Files\Git\bin\bash.exe",
        ] {
            assert!(denied(name).is_none(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_listed_executables_run() {
        let sh = file_of(Path::new("/bin/sh"));
        assert_eq!(
            judge("/bin/sh", &[]).unwrap(),
            Verdict::NotAllowed(sh.clone())
        );
        assert!(matches!(
            judge("sh", &[PathBuf::from("/bin/sh")]).unwrap(),
            Verdict::Allowed(_)
        ));
        // A link to an allowed program is that program.
        let dir = std::env::temp_dir().join(format!("deckpilot-policy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("shell-link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/bin/sh", &link).unwrap();
        assert!(matches!(
            judge(link.to_str().unwrap(), &[PathBuf::from("/bin/sh")]).unwrap(),
            Verdict::Allowed(_)
        ));
        // A link named innocently to a denied program is denied.
        if Path::new("/usr/bin/sudo").exists() {
            let sneaky = dir.join("helper");
            let _ = std::fs::remove_file(&sneaky);
            std::os::unix::fs::symlink("/usr/bin/sudo", &sneaky).unwrap();
            assert!(matches!(
                judge(sneaky.to_str().unwrap(), std::slice::from_ref(&sneaky)).unwrap(),
                Verdict::Denied(..)
            ));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file whose path holds a line break is never allowed: allowing it
    /// would add another line, another program, to the list.
    #[cfg(unix)]
    #[test]
    fn a_path_with_a_line_break_never_runs() {
        let dir = std::env::temp_dir().join(format!("deckpilot-policy-nl-{}", std::process::id()));
        let odd = dir.join("d\n");
        std::fs::create_dir_all(&odd).unwrap();
        let program = odd.join("tool");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        assert!(matches!(
            judge(program.to_str().unwrap(), std::slice::from_ref(&program)).unwrap(),
            Verdict::Denied(..)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows: the canonical (`\\?\`) file and an entry written with
    /// another case are the same program.
    #[cfg(windows)]
    #[test]
    fn windows_entries_match_their_canonical_file() {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let cmd = format!(r"{root}\System32\cmd.exe");
        let entry = PathBuf::from(cmd.to_uppercase());
        assert!(matches!(
            judge(&cmd, std::slice::from_ref(&entry)).unwrap(),
            Verdict::Allowed(_)
        ));
        let canonical = std::fs::canonicalize(&cmd).unwrap();
        assert!(canonical.to_string_lossy().starts_with(r"\\?\"));
        assert!(matches!(
            judge(&cmd, &[canonical]).unwrap(),
            Verdict::Allowed(_)
        ));
    }

    #[test]
    fn batch_files_are_told_by_the_name_windows_uses() {
        for name in [
            r"C:\tools\x.bat",
            r"C:\tools\x.cmd",
            r"C:\tools\x.bat.",
            r"C:\tools\x.BAT..",
            r"C:\tools\x.Cmd . ",
            "/opt/x.cmd",
        ] {
            assert!(batch_file(Path::new(name)), "{name}");
        }
        for name in [r"C:\tools\x.exe", r"C:\tools\batch", r"C:\tools\x.bat.exe"] {
            assert!(!batch_file(Path::new(name)), "{name}");
        }
        for value in [
            r"C:\tools\deploy.bat.",
            "deploy.bat..",
            r"C:\tools\x.exe. ",
            "tool.",
        ] {
            assert!(trailing_dot_or_space(value), "{value}");
        }
        for value in [
            r"C:\tools\deploy.exe",
            "cmd.exe",
            r"C:\Program Files\x\y.exe",
        ] {
            assert!(!trailing_dot_or_space(value), "{value}");
        }
        assert_eq!(
            startable(Path::new(r"\\?\C:\Windows\System32\cmd.exe")),
            PathBuf::from(r"C:\Windows\System32\cmd.exe")
        );
        assert_eq!(
            startable(Path::new(r"\\?\UNC\server\share\x.exe")),
            PathBuf::from(r"\\?\UNC\server\share\x.exe")
        );
    }

    /// A batch file never runs, however it is spelt or found: `x.bat.`
    /// would start `x.bat` through `cmd /c` (CVE-2024-43402's bypass).
    #[cfg(windows)]
    #[test]
    fn batch_files_never_run_however_they_are_named() {
        let dir = std::env::temp_dir().join(format!("deckpilot-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["x.bat", "x.cmd", "y.BAT"] {
            std::fs::write(dir.join(file), "@echo off\r\n").unwrap();
        }
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        for value in [
            path("x.bat"),
            path("x.cmd"),
            path("x.bat."),
            path("x.BAT.."),
            path("x.cmd "),
            path("y.bat"),
            path("Y.Bat."),
        ] {
            let allowed = [dir.join("x.bat"), dir.join("x.cmd"), dir.join("y.BAT")];
            let error = judge(&value, &allowed).unwrap_err();
            assert_eq!(
                error.reason.as_deref(),
                Some(reason::PROGRAM_NOT_FOUND),
                "{value}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An allowed program starts as the file it is, without the `\\?\`
    /// prefix, however the request spells it.
    #[cfg(windows)]
    #[test]
    fn an_allowed_program_starts_as_the_file_it_is() {
        if !WINDOWS_SESSIONS {
            return;
        }
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let cmd = PathBuf::from(format!(r"{root}\System32\cmd.exe"));
        let canonical = file_of(&cmd);
        for value in [
            cmd.to_string_lossy().into_owned(),
            cmd.to_string_lossy().to_uppercase(),
            "cmd.exe".into(),
        ] {
            for entry in [cmd.clone(), canonical.clone()] {
                let Verdict::Allowed(started) = judge(&value, &[entry]).unwrap() else {
                    panic!("{value}")
                };
                assert_eq!(started, startable(&canonical), "{value}");
                assert!(!started.to_string_lossy().starts_with(r"\\?\"), "{value}");
            }
        }
    }

    #[test]
    fn the_setting_holds_absolute_paths_one_per_line() {
        let list = allowed_list("  /usr/bin/bonprix \n\nrelative/tool\n");
        if cfg!(windows) {
            assert_eq!(list, Vec::<PathBuf>::new());
        } else {
            assert_eq!(list, [PathBuf::from("/usr/bin/bonprix")]);
        }
    }
}
