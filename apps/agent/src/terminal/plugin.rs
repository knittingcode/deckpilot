//! What a plugin may run in a terminal session: the host side of the
//! planned plugin `terminal` permission and of Scripts' interactive runs
//! (`docs/terminal.md`, "Plugins and Scripts"). Nothing calls it yet: no
//! plugin API level offers terminal sessions, and the broker has no such
//! permission. It is the one rule the agent will apply when one does, so
//! that rule can be reviewed and tested before any plugin reaches it.
//!
//! A program runs for a plugin only when **all** of these hold:
//!
//! 1. the plugin is first-party (a bundled copy admitted by the
//!    privileged policy): the permission is high tier and not offered to
//!    others;
//! 2. the user's own rules allow it ([`super::policy`]): never privilege
//!    escalation or container tools, and only an executable on the user's
//!    allow-list;
//! 3. the plugin's manifest lists it (its executable allow-list, names or
//!    absolute paths, as the user consented to them);
//! 4. the run's own grant names it: for Scripts, the script's grant
//!    (`ProcessGrant` with an `interactive` flag in the design); for
//!    another plugin, its consented permission.
//!
//! Each list is compared as the files its entries are (links followed),
//! so a name and a path to the same program agree, and a link named
//! innocently is the program it points to.
// Nothing outside the tests calls it until a plugin API level does; the
// tests are Unix only, so a Windows test build uses none of it either.
#![cfg_attr(not(all(test, unix)), allow(dead_code))]

use std::path::{Path, PathBuf};

use deckpilot_ipc::IpcError;

use super::policy::{self, Verdict};

/// What a plugin brings to a start.
#[derive(Debug, Clone, Copy)]
pub struct PluginGate<'a> {
    /// The plugin is first-party.
    pub first_party: bool,
    /// The executables its manifest lists.
    pub manifest: &'a [String],
    /// The executables the run's grant names.
    pub granted: &'a [String],
}

/// Why a program may not run for a plugin, or the file it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginVerdict {
    Allowed(PathBuf),
    /// Only first-party plugins get terminal sessions.
    NotFirstParty,
    /// Never runs (escalation, container tools).
    Denied(PathBuf, &'static str),
    /// The user has not allowed it on this computer.
    NotAllowed(PathBuf),
    /// The plugin's manifest does not list it.
    NotInManifest(PathBuf),
    /// The run's grant does not name it.
    NotGranted(PathBuf),
}

impl PluginVerdict {
    /// The stable reason of a refusal (`terminal.*`), for the audit log
    /// and the plugin's error.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Allowed(_) => None,
            Self::NotFirstParty => Some("terminal.notFirstParty"),
            Self::Denied(..) => Some(deckpilot_ipc::terminal::reason::DENIED),
            Self::NotAllowed(_) => Some(deckpilot_ipc::terminal::reason::NOT_ALLOWED),
            Self::NotInManifest(_) => Some("terminal.notInManifest"),
            Self::NotGranted(_) => Some("terminal.notGranted"),
        }
    }
}

/// The file an entry of a plugin's list is: an absolute path as it is, a
/// bare name looked up as `program` is; `None` when it names nothing
/// here.
fn file_of_entry(entry: &str) -> Option<PathBuf> {
    let path = policy::resolve(entry).ok()?;
    Some(std::fs::canonicalize(&path).unwrap_or(path))
}

fn lists(entries: &[String], file: &Path) -> bool {
    entries
        .iter()
        .filter_map(|entry| file_of_entry(entry))
        .any(|listed| listed == file)
}

/// What the rules say about `program` for a plugin.
pub fn judge(
    program: &str,
    user_allowed: &[PathBuf],
    gate: PluginGate<'_>,
) -> Result<PluginVerdict, IpcError> {
    if !gate.first_party {
        return Ok(PluginVerdict::NotFirstParty);
    }
    let path = match policy::judge(program, user_allowed)? {
        Verdict::Denied(file, why) => return Ok(PluginVerdict::Denied(file, why)),
        Verdict::NotAllowed(file) => return Ok(PluginVerdict::NotAllowed(file)),
        Verdict::Allowed(path) => path,
    };
    let file = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if !lists(gate.manifest, &file) {
        return Ok(PluginVerdict::NotInManifest(file));
    }
    if !lists(gate.granted, &file) {
        return Ok(PluginVerdict::NotGranted(file));
    }
    Ok(PluginVerdict::Allowed(path))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_program_runs_for_a_plugin_only_when_every_list_names_it() {
        let user = [PathBuf::from("/bin/sh")];
        let manifest = names(&["sh"]);
        let granted = names(&["/bin/sh"]);
        let gate = PluginGate {
            first_party: true,
            manifest: &manifest,
            granted: &granted,
        };
        assert!(matches!(
            judge("sh", &user, gate).unwrap(),
            PluginVerdict::Allowed(_)
        ));
        // Third-party plugins never get one.
        let third = PluginGate {
            first_party: false,
            ..gate
        };
        assert_eq!(
            judge("sh", &user, third).unwrap(),
            PluginVerdict::NotFirstParty
        );
        // The user's list comes first.
        assert!(matches!(
            judge("sh", &[], gate).unwrap(),
            PluginVerdict::NotAllowed(_)
        ));
        // Not in the manifest, or not granted to this run.
        let empty: Vec<String> = Vec::new();
        let unlisted = PluginGate {
            manifest: &empty,
            ..gate
        };
        assert!(matches!(
            judge("sh", &user, unlisted).unwrap(),
            PluginVerdict::NotInManifest(_)
        ));
        let ungranted = PluginGate {
            granted: &empty,
            ..gate
        };
        let verdict = judge("sh", &user, ungranted).unwrap();
        assert!(matches!(verdict, PluginVerdict::NotGranted(_)));
        assert_eq!(verdict.reason(), Some("terminal.notGranted"));
    }

    #[test]
    fn escalation_never_runs_for_a_plugin_whatever_every_list_says() {
        if !Path::new("/usr/bin/sudo").exists() {
            return;
        }
        let user = [PathBuf::from("/usr/bin/sudo")];
        let all = names(&["sudo", "/usr/bin/sudo"]);
        let gate = PluginGate {
            first_party: true,
            manifest: &all,
            granted: &all,
        };
        let verdict = judge("sudo", &user, gate).unwrap();
        assert!(matches!(verdict, PluginVerdict::Denied(..)), "{verdict:?}");
        assert_eq!(verdict.reason(), Some("terminal.denied"));
    }

    #[test]
    fn a_link_in_a_list_is_the_program_it_points_to() {
        let dir =
            std::env::temp_dir().join(format!("deckpilot-plugin-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("innocent");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/bin/sh", &link).unwrap();
        let user = [PathBuf::from("/bin/sh")];
        let manifest = vec![link.to_string_lossy().into_owned()];
        let granted = names(&["sh"]);
        let gate = PluginGate {
            first_party: true,
            manifest: &manifest,
            granted: &granted,
        };
        assert!(matches!(
            judge("/bin/sh", &user, gate).unwrap(),
            PluginVerdict::Allowed(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
