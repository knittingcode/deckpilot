//! The released Scripts plugin (`deckpilot.scripts` 0.1.0) as the release
//! bundles it: the signed artifact `plugins/first-party/artifacts.json`
//! locks, verified with the pinned publisher keys and unpacked
//! (`support/official.rs`), class `default` (`bundled.json`), with its own
//! module (QuickJS-NG), through the real agent and the real sandboxed host
//! (feature `plugins`). `plugins_scripts.rs` runs the bridge itself over a
//! test fixture; this runs real JavaScript.
//!
//! * `a_fresh_install_waits_for_consent_and_runs_nothing_before_it`: a
//!   fresh install seeds it disabled, its high-tier `scripts` permission
//!   not granted (only the low-tier `hostViews` is derived), listed
//!   `disabled` by the catalog; its `run` runs nothing (a script that
//!   would write a file leaves no file), a restart does not enable it, and
//!   enabling without consent is refused. With the user's consent to
//!   `scripts` and `hostViews` it runs: the script reads and writes inside
//!   its folder grant, and a read outside it is refused (`outsideScope`).
#![cfg(feature = "plugins")]

#[path = "support/first_party.rs"]
mod first_party;
mod support;

use std::path::PathBuf;

use deckpilot_core::script::Script;
use deckpilot_core::script_grants::{FsAccess, FsRoot, FsScope, ScriptGrants};
use deckpilot_core::{ActionInstanceId, ParameterValue, Profile, ScriptId};
use deckpilot_ipc::plugins::{
    BundledClass, BundledStatus, PermissionStatus, PermissionTier, PluginState, reason,
};
use deckpilot_ipc::{ClientError, Request, Response};
use deckpilot_plugin_bundled::BundleClass;
use deckpilot_storage::ConfigStore as _;
use first_party::{Env, FirstParty};
use serde_json::{Value, json};

const SCRIPTS: FirstParty = FirstParty {
    id: "deckpilot.scripts",
    released: "default",
};

/// `path` without Windows' verbatim prefix, as a folder picker returns it.
fn plain(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.display().to_string();
        let drive = |rest: &&str| rest.as_bytes().get(1) == Some(&b':');
        if let Some(rest) = text.strip_prefix(r"\\?\").filter(drive) {
            return PathBuf::from(rest);
        }
    }
    path
}

struct Fixture {
    env: Env,
    granted: PathBuf,
    script: ScriptId,
    /// A stored action running the script, as a key runs it.
    action: ActionInstanceId,
}

/// A fresh install bundling the released Scripts, with a profile holding
/// one trusted script that may write in the folder "Granted źródła": it
/// reads `inside.txt` there, writes `made.txt` there and tries to read
/// `secret.txt` next to it.
fn fixture(name: &str) -> Fixture {
    let profile = Profile::new("Work");
    let env = Env::new(
        name,
        SCRIPTS,
        BundleClass::Default,
        Some((&profile, None)),
        None,
    );
    let root = env.dir.path().join("files");
    for dir in ["Granted źródła", "Outside"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let root = plain(root.canonicalize().unwrap());
    let granted = root.join("Granted źródła");
    let outside = root.join("Outside");
    std::fs::write(granted.join("inside.txt"), "inside\n").unwrap();
    std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
    let source = format!(
        r#"const granted = {granted};
const outside = {outside};
const read = deckpilot.fs.readFile(deckpilot.path.join(granted, "inside.txt"));
deckpilot.fs.writeFile(deckpilot.path.join(granted, "made.txt"), "made\n", {{ createOnly: true }});
let refused = null;
try {{
  deckpilot.fs.readFile(deckpilot.path.join(outside, "secret.txt"));
}} catch (e) {{
  refused = e.code;
}}
({{ read, refused, platform: deckpilot.platform }})
"#,
        granted = Value::from(granted.display().to_string()),
        outside = Value::from(outside.display().to_string()),
    );
    let store = support::open_store(&env.paths, &env.key);
    let script = store
        .create_script(profile.id, &Script::new("Released", source))
        .unwrap();
    let grants = ScriptGrants {
        fs: vec![FsScope {
            root: FsRoot::Directory {
                path: granted.clone(),
                label: "Granted".into(),
            },
            access: FsAccess::Write,
            root_destructive: false,
        }],
        ..ScriptGrants::default()
    };
    store
        .set_script_grants(profile.id, script.id, &grants)
        .unwrap();
    let mut stored = store.load_profile(profile.id).unwrap().unwrap();
    let action = first_party::instance(
        &mut stored,
        SCRIPTS.id,
        "run",
        &[("script", ParameterValue::Text(script.id.to_string()))],
    );
    store.save_profile(&stored).unwrap();
    drop(store);
    Fixture {
        env,
        granted,
        script: script.id,
        action,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_install_waits_for_consent_and_runs_nothing_before_it() {
    let f = fixture("plugins-scripts-released");
    let released = support::official::locked_version(SCRIPTS.id);
    let made = f.granted.join("made.txt");

    for start in 0..2 {
        let agent = f.env.start().await;
        // Seeded by the fresh install (class `default`), never enabled:
        // its `scripts` permission is high tier.
        let seeded = agent.seeded().await;
        assert_eq!(seeded.state, PluginState::Disabled, "start {start}");
        assert_eq!(seeded.version, released);
        let details = agent.details().await;
        let mut kinds: Vec<&str> = details
            .permissions
            .iter()
            .map(|p| p.key.split(':').next().unwrap())
            .collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds, ["hostViews", "scripts"], "{details:?}");
        // Only the low tier is derived at install (`hostViews`); the
        // high-tier `scripts` waits for the user's consent.
        for permission in &details.permissions {
            if permission.kind == "scripts" {
                assert_eq!(permission.tier, PermissionTier::High, "{permission:?}");
                assert_eq!(
                    permission.status,
                    PermissionStatus::NotGranted,
                    "{} granted without consent",
                    permission.key
                );
            } else {
                assert_eq!(permission.tier, PermissionTier::Low, "{permission:?}");
                assert_eq!(
                    permission.status,
                    PermissionStatus::Granted,
                    "the low tier is derived at install: {permission:?}"
                );
            }
        }
        let Response::BundledPlugins { plugins } = agent.ok(Request::ListBundledPlugins).await
        else {
            panic!("bundled plugins expected");
        };
        let entry = plugins
            .iter()
            .find(|p| p.id == SCRIPTS.id)
            .unwrap_or_else(|| panic!("{plugins:?}"));
        assert_eq!(entry.class, BundledClass::Default, "{entry:?}");
        assert_eq!(entry.status, BundledStatus::Disabled, "{entry:?}");
        assert_eq!(entry.installed_version.as_deref(), Some(released.as_str()));

        // Nothing runs before consent: not from the app's "Try it", not
        // from a stored action (as a key runs it).
        match agent
            .request(Request::InvokePluginAction {
                plugin: SCRIPTS.id.into(),
                action: "run".into(),
                params: serde_json::from_value(json!({ "script": f.script.to_string() })).unwrap(),
            })
            .await
        {
            Err(ClientError::Agent(e)) => {
                assert!(e.message.contains("not enabled"), "{e:?}");
            }
            other => panic!("a disabled plugin must not run: {other:?}"),
        }
        let refused = agent.run_action(f.action).await;
        assert!(!refused.ok, "{refused:?}");
        assert!(!made.exists(), "the script ran without consent");
        agent.stop().await;
    }

    let agent = f.env.start().await;
    // Enabling without consent to its permissions is refused.
    match agent
        .request(Request::EnablePlugin {
            plugin: SCRIPTS.id.into(),
            consent: Vec::new(),
        })
        .await
    {
        Err(ClientError::Agent(e)) => {
            assert_eq!(e.reason.as_deref(), Some(reason::CONSENT_REQUIRED), "{e:?}");
            assert!(e.message.contains("scripts"), "{e:?}");
        }
        other => panic!("enabling without consent must be refused: {other:?}"),
    }
    assert_eq!(agent.summary().await.unwrap().state, PluginState::Disabled);
    assert!(!made.exists());

    // With the user's consent: the released module runs the script, from
    // the stored action as a key runs it.
    agent.enable().await;
    let outcome = agent.run_action(f.action).await;
    assert!(outcome.ok, "{outcome:?}\n{}", agent.log());
    let result: Value = serde_json::from_str(&outcome.data["result"]).unwrap();
    assert_eq!(result["read"], "inside\n", "{result}");
    assert_eq!(result["refused"], "outsideScope", "{result}");
    assert!(!result.to_string().contains("secret"), "{result}");
    assert_eq!(std::fs::read_to_string(&made).unwrap(), "made\n");
    agent.stop().await;
}
