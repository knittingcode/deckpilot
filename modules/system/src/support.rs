//! Validation shared by the system actions. Paths inside resources and
//! URLs to open are checked by the core (`deckpilot_core::paths`), which
//! the plugin host shares; they are re-exported here unchanged.

use std::path::{Path, PathBuf};

use deckpilot_core::ActionResult;
pub use deckpilot_core::paths::{existing, existing_inside, join_inside, resolve, web_url};

use crate::codes;

/// Most arguments a command or application may be given.
pub const MAX_ARGUMENTS: usize = 64;
/// Longest single argument, in characters.
pub const MAX_ARGUMENT_CHARS: usize = 4096;

/// A failure, as the action's result.
pub type Failure = ActionResult;

pub fn fail(code: &str, message: impl Into<String>) -> Failure {
    ActionResult::error(code, message)
}

/// Arguments from a multi-line parameter: one per line, empty lines
/// skipped. Nothing is split on spaces or interpreted.
pub fn arguments(text: Option<&str>) -> Result<Vec<String>, Failure> {
    let lines: Vec<String> = text
        .unwrap_or_default()
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    if lines.len() > MAX_ARGUMENTS {
        return Err(fail(
            codes::INVALID_ARGUMENTS,
            format!("at most {MAX_ARGUMENTS} arguments are allowed"),
        ));
    }
    if let Some(position) = lines
        .iter()
        .position(|a| a.chars().count() > MAX_ARGUMENT_CHARS || a.contains('\0'))
    {
        // By its position: the value may be a secret or a variable's.
        return Err(fail(
            codes::INVALID_ARGUMENTS,
            format!(
                "item {} is longer than {MAX_ARGUMENT_CHARS} characters or contains a null \
                 character",
                position + 1
            ),
        ));
    }
    Ok(lines)
}

/// The program a resource value names: an absolute path to an existing
/// file, or a bare name found on `PATH`. Relative paths are refused because
/// their meaning depends on the working directory.
pub fn program(value: &str) -> Result<PathBuf, Failure> {
    let value = value.trim();
    let path = Path::new(value);
    if value.contains('/') || value.contains('\\') {
        if !path.is_absolute() {
            return Err(fail(
                codes::INVALID_PATH,
                format!("the program “{value}” must be an absolute path or a name on PATH"),
            ));
        }
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(fail(
                codes::NOT_FOUND,
                format!("the program {value} does not exist"),
            ))
        };
    }
    if value.is_empty() || value.contains(char::is_whitespace) {
        return Err(fail(
            codes::INVALID_PATH,
            format!("“{value}” is not a program name"),
        ));
    }
    find_on_path(value).ok_or_else(|| {
        fail(
            codes::NOT_FOUND,
            format!("the program “{value}” was not found on PATH"),
        )
    })
}

/// A command line as a list (`argv`, one item per line): item 0 is the
/// program, by the rule of [`program`], the rest its arguments, each passed
/// as it is. At most [`MAX_ARGUMENTS`] items, each as [`arguments`] checks
/// it; empty lines are skipped. Nothing goes through a shell.
pub fn command(text: Option<&str>) -> Result<(String, PathBuf, Vec<String>), Failure> {
    let mut items = arguments(text)?;
    if items.is_empty() {
        return Err(fail(
            codes::INVALID_ARGUMENTS,
            "the command is empty: its first item is the program",
        ));
    }
    let named = items.remove(0);
    let path = program(&named)?;
    Ok((named.trim().to_owned(), path, items))
}

/// Programs that also run or write what their arguments say, besides the
/// shells and the programs that run any program they are given
/// (`deckpilot_core::script_grants::command_class`): `git -c
/// core.sshCommand=…`, `tar --to-command`, `rsync -e`, `awk 'system(…)'`,
/// interpreters and terminal multiplexers.
pub const RUNS_WHAT_ARGUMENTS_SAY: &[&str] = &[
    "git", "nodejs", "tar", "rsync", "scp", "awk", "gawk", "mawk", "nawk", "sed", "gsed", "expect",
    "tmux", "screen", "script", "pypy", "pypy3", "rscript", "julia",
];

/// Whether the program `named` (as written) and found at `path` is a shell
/// or a program that runs any other program it is given (an interpreter,
/// `env`, `xargs`…; `deckpilot_core::script_grants::command_class`), or one
/// of [`RUNS_WHAT_ARGUMENTS_SAY`], by the name written, the path found or
/// the file it is: values put into its arguments can make it run anything.
pub fn runs_what_it_is_given(named: &str, path: &Path) -> bool {
    use deckpilot_core::script_grants::{CommandClass, command_class};
    let file = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    [
        named.to_owned(),
        path.to_string_lossy().into_owned(),
        file.to_string_lossy().into_owned(),
    ]
    .iter()
    .any(|name| {
        matches!(
            command_class(name),
            CommandClass::Shell | CommandClass::RunsAnyProgram
        ) || RUNS_WHAT_ARGUMENTS_SAY.contains(&program_name(name).as_str())
    })
}

/// The file name `command` stands for, lowercase, without a program
/// extension, and without a version suffix (`pypy3.10`, `julia-1.11`).
fn program_name(command: &str) -> String {
    let mut name = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command)
        .to_lowercase();
    for ext in [".exe", ".com", ".cmd", ".bat"] {
        if let Some(stem) = name.strip_suffix(ext) {
            name = stem.to_owned();
            break;
        }
    }
    if RUNS_WHAT_ARGUMENTS_SAY.contains(&name.as_str()) {
        return name;
    }
    name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-')
        .to_owned()
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) && Path::new(name).extension().is_none() {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            extensions
                .iter()
                .map(move |ext| dir.join(format!("{name}{ext}")))
        })
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_lines_and_never_split() {
        assert_eq!(
            arguments(Some("--name\nJohn Smith\r\n\n; rm -rf /")).unwrap(),
            ["--name", "John Smith", "; rm -rf /"]
        );
        assert_eq!(arguments(None).unwrap(), Vec::<String>::new());
        let many = "a\n".repeat(MAX_ARGUMENTS + 1);
        assert!(arguments(Some(&many)).is_err());
        let error = arguments(Some("first\nse\0cret")).unwrap_err();
        assert!(error.message.contains("item 2"), "{}", error.message);
        assert!(!error.message.contains("cret"), "{}", error.message);
    }

    #[test]
    fn programs_must_be_absolute_or_on_path() {
        assert_eq!(
            program("bin/tool").unwrap_err().code.as_deref(),
            Some(codes::INVALID_PATH)
        );
        assert_eq!(
            program("deckpilot-no-such-program")
                .unwrap_err()
                .code
                .as_deref(),
            Some(codes::NOT_FOUND)
        );
        assert!(program("ls -la").is_err());
        let found = if cfg!(windows) { "cmd" } else { "sh" };
        assert!(program(found).unwrap().is_absolute());
    }

    #[test]
    fn a_command_is_its_program_then_its_arguments() {
        let found = if cfg!(windows) { "cmd" } else { "sh" };
        let (named, path, args) =
            command(Some(&format!("{found}\n--flag\n\nvalue with spaces"))).unwrap();
        assert_eq!(named, found);
        assert!(path.is_absolute());
        assert_eq!(args, ["--flag", "value with spaces"]);
        for bad in [None, Some(""), Some("\n\n")] {
            assert_eq!(
                command(bad).unwrap_err().code.as_deref(),
                Some(codes::INVALID_ARGUMENTS),
                "{bad:?}"
            );
        }
        assert_eq!(
            command(Some("bin/tool\nx")).unwrap_err().code.as_deref(),
            Some(codes::INVALID_PATH)
        );
        let many = format!("{found}\n{}", "a\n".repeat(MAX_ARGUMENTS));
        assert!(command(Some(&many)).is_err());
    }

    #[test]
    fn shells_and_programs_that_run_others_are_told_apart() {
        let path = |p: &str| std::path::PathBuf::from(p);
        assert!(runs_what_it_is_given("sh", &path("/bin/sh")));
        assert!(runs_what_it_is_given("bash", &path("/usr/local/bin/bash")));
        assert!(runs_what_it_is_given("python3", &path("/usr/bin/python3")));
        assert!(runs_what_it_is_given("env", &path("/usr/bin/env")));
        assert!(runs_what_it_is_given(
            "x",
            &path(r"C:\\Windows\\System32\\cmd.exe")
        ));
        assert!(!runs_what_it_is_given(
            "bonprix",
            &path("/opt/bonprix/bin/bonprix")
        ));
        for also in [
            "git",
            "/usr/bin/git",
            "nodejs",
            "tar",
            "rsync",
            "scp",
            "awk",
            "sed",
            "expect",
            "tmux",
            "screen",
            "script",
            "pypy3.10",
            "Rscript",
            "julia-1.11",
            r"C:\Program Files\Git\cmd\git.exe",
        ] {
            assert!(runs_what_it_is_given(also, &path(also)), "{also}");
        }
        assert!(!runs_what_it_is_given(
            "gitk-viewer",
            &path("/opt/gitk-viewer")
        ));
    }
}
