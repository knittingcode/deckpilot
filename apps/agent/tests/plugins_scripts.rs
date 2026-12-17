//! Plugin API 1.14 compatibility: the Scripts plugin (`deckpilot.scripts`
//! 0.1.1, the bundled release) at the agent's `PLUGIN_API` 1.14, through the real agent and the
//! real sandboxed host (feature `plugins`; `docs/scripts-bridge.md`).
//!
//! Scripts 0.1.1 (0.1.0's dependency-only rebuild) is staged as the
//! privileged policy reviewed it and as it was released: its contract
//! (`plugins/first-party/contracts/deckpilot.scripts/`: manifest, LICENSE,
//! locales, icon) over the module of the test fixture
//! `plugins/first-party/test-fixtures/scripts-bridge`, which has no
//! JavaScript runtime and sends the bridge requests a script's source lists,
//! verbatim. Every decision below is the agent's.
//!
//! * `scripts_0_1_0_installs_and_enables_at_1_14`: seeded disabled (its
//!   `scripts` permission is high tier), enabled with the user's consent;
//!   the privileged policy admits exactly the reviewed manifest.
//! * `a_trusted_script_stays_inside_its_grants`: a read inside the
//!   granted folder works, one outside is refused, the granted program
//!   runs, another program and a shell are refused without starting.
//! * `an_untrusted_script_never_runs`: refused at `script.load`
//!   (`script-needs-review`), and a script the profile does not have is
//!   `script-missing`.
//! * `the_call_budget_holds`: past the manifest's 4,096 host calls the
//!   host answers `throttled` (`limit`) itself and the run ends normally.
//! * `the_time_limit_holds`: a sleep past the script's time limit is cut
//!   off with `timedOut`.
//! * `a_confirmation_round_deletes_only_what_the_user_confirmed`: a
//!   deletion is refused with a token, confirmed in the app's dialog, then
//!   carried out once with the token.
//! * `stopping_the_run_ends_the_script`: cancelling the workflow run ends
//!   the script's wait at once.
//! * `a_paused_run_s_script_keeps_the_run_s_project` (#708, decision
//!   OD-5): a Scripts step after a question sees the project, and the
//!   repository folder, the run started with, like the run's templates,
//!   although the user switched the project and moved the folder while it
//!   waited.
//! * `an_agent_of_1_13_refuses_scripts`: with the test-only
//!   `DECKPILOT_TEST_PLUGIN_API` at 1.13, the copy is not seeded and the
//!   catalog lists it `incompatible`.
#![cfg(feature = "plugins")]

#[path = "support/first_party.rs"]
mod first_party;
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use deckpilot_core::script::Script;
use deckpilot_core::script_grants::{
    FsAccess, FsRoot, FsScope, ProcessCwd, ProcessEnv, ProcessGrant, ScriptGrants,
};
use deckpilot_core::{Profile, ScriptId};
use deckpilot_ipc::plugins::{BundledStatus, PluginState};
use deckpilot_ipc::{Request, Response};
use deckpilot_plugin_bundled::BundleClass;
use deckpilot_storage::ConfigStore as _;
use first_party::{Env, FirstParty, Outcome};
use serde_json::{Value, json};

const SCRIPTS: FirstParty = FirstParty {
    id: "deckpilot.scripts",
    released: "default",
};

fn runtime() -> PathBuf {
    first_party::repo().join("plugins/runtime")
}

/// The files the privileged policy reviewed for Scripts 0.1.1 (and 0.1.0
/// before it), the bundled release's (the contract).
fn reviewed() -> PathBuf {
    first_party::repo().join("plugins/first-party/contracts/deckpilot.scripts")
}

/// The fixture's module, built with the `guest` profile (or taken from
/// `DECKPILOT_E2E_WASM_DIR`).
fn module() -> &'static Path {
    static MODULE: OnceLock<PathBuf> = OnceLock::new();
    MODULE.get_or_init(|| {
        const FILE: &str = "deckpilot_scripts_bridge_fixture.wasm";
        if let Some(dir) = std::env::var_os("DECKPILOT_E2E_WASM_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.join(FILE).is_file())
        {
            return dir.join(FILE);
        }
        let status = Command::new(option_env!("CARGO").unwrap_or("cargo"))
            .current_dir(runtime())
            .args([
                "build",
                "--locked",
                "-p",
                "deckpilot-scripts-bridge-fixture",
                "--target",
                "wasm32-unknown-unknown",
                "--profile",
                "guest",
            ])
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .status()
            .expect("cargo runs");
        assert!(status.success(), "the fixture did not build");
        runtime()
            .join("target/wasm32-unknown-unknown/guest")
            .join(FILE)
    })
}

/// The reviewed files and the fixture's module, as `build.sh` would stage
/// the release.
fn bundle(dir: &Path) -> PathBuf {
    let bundle = dir.join("scripts-bundle");
    for file in [
        "manifest.json",
        "LICENSE",
        "assets/icon-128.png",
        "locales/en.json",
        "locales/pl.json",
    ] {
        let to = bundle.join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(reviewed().join(file), to).unwrap();
    }
    std::fs::copy(module(), bundle.join("plugin.wasm")).unwrap();
    bundle
}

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
    /// The folder the trusted script may read.
    granted: PathBuf,
    trusted: ScriptId,
}

/// Where a script's source points: the granted folder, the one next to
/// it and a working folder.
struct Places<'a> {
    granted: &'a Path,
    outside: &'a Path,
    cwd: &'a Path,
}

/// A profile with one script, trusted, whose source `source` gives, with
/// its grants: read the folder "Granted źródła", run `git` anywhere.
fn fixture(name: &str, api: Option<&str>, source: impl Fn(&Places<'_>) -> Value) -> Fixture {
    let profile = Profile::new("Work");
    let staging = support::TempDir::new(&format!("{name}-bundle"));
    let mut env = Env::fixture(
        name,
        SCRIPTS,
        &bundle(staging.path()),
        BundleClass::Default,
        Some((&profile, None)),
        None,
    );
    if let Some(api) = api {
        env.extra_env
            .push(("DECKPILOT_TEST_PLUGIN_API".into(), api.into()));
    }
    let root = env.dir.path().join("files");
    for dir in ["Granted źródła", "Outside", "Work"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let root = plain(root.canonicalize().unwrap());
    // The working folder is a git repository, for the granted `git`.
    let init = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(root.join("Work"))
        .status()
        .expect("git runs");
    assert!(init.success());
    let granted = root.join("Granted źródła");
    let outside = root.join("Outside");
    std::fs::write(granted.join("inside.txt"), "inside\n").unwrap();
    std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
    let source = source(&Places {
        granted: &granted,
        outside: &outside,
        cwd: &root.join("Work"),
    });
    let store = support::open_store(&env.paths, &env.key);
    let script = store
        .create_script(profile.id, &Script::new("Bridge", source.to_string()))
        .unwrap();
    let grants = ScriptGrants {
        fs: vec![FsScope {
            root: FsRoot::Directory {
                path: granted.clone(),
                label: "Granted".into(),
            },
            access: FsAccess::Read,
            root_destructive: false,
        }],
        process: vec![ProcessGrant {
            command: "git".into(),
            cwd: ProcessCwd::Any,
            env: ProcessEnv::None,
            unrestricted_args: false,
        }],
        ..ScriptGrants::default()
    };
    store
        .set_script_grants(profile.id, script.id, &grants)
        .unwrap();
    drop(store);
    Fixture {
        env,
        granted,
        trusted: script.id,
    }
}

/// Another script of the active profile: trusted (made in the editor,
/// no grants) or not (imported).
fn add_script(env: &Env, script: &Script, trusted: bool) {
    let store = support::open_store(&env.paths, &env.key);
    let profile = store.active_profile().unwrap().unwrap();
    if trusted {
        store.create_script(profile, script).unwrap();
    } else {
        store.put_untrusted_script(profile, script).unwrap();
    }
}

fn path(path: &Path) -> Value {
    json!({ "path": path.display().to_string() })
}

/// The run's `result` output.
fn result(outcome: &Outcome) -> Value {
    assert!(outcome.ok, "{outcome:?}");
    serde_json::from_str(&outcome.data["result"]).unwrap()
}

/// The script code of a refused reply.
fn script_code(reply: &Value) -> &str {
    reply
        .pointer("/error/script/code")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("not a refusal with a script code: {reply}"))
}

/// The `ok` value of the script's last reply, from the Scripts node's
/// `result` output in a run's record. The record keeps the start of a long
/// output only; `last` comes first (the output's keys are sorted).
fn last_reply(run: &deckpilot_core::ExecutionRecord) -> Value {
    let result = &first_party::node(run, "run").output["result"];
    let mut stream = serde_json::Deserializer::from_str(
        result
            .strip_prefix(r#"{"last":"#)
            .unwrap_or_else(|| panic!("not the fixture's result: {result}")),
    )
    .into_iter::<Value>();
    let last = stream
        .next()
        .unwrap_or_else(|| panic!("no last reply: {result}"))
        .unwrap_or_else(|e| panic!("{e}: {result}"));
    last.get("ok")
        .cloned()
        .unwrap_or_else(|| panic!("not a success: {result}"))
}

async fn run(agent: &first_party::Agent, script: ScriptId) -> Outcome {
    agent
        .invoke("run", &json!({ "script": script.to_string() }))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scripts_0_1_0_installs_and_enables_at_1_14() {
    let f = fixture("plugins-scripts-enable", None, |_| json!({"calls": []}));
    let agent = f.env.start().await;
    let seeded = agent.seeded().await;
    // High tier: never enabled without the user's consent.
    assert_eq!(seeded.state, PluginState::Disabled, "{seeded:?}");
    let granted = agent.enable().await;
    let mut kinds: Vec<&str> = granted
        .iter()
        .map(|k| k.split(':').next().unwrap())
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds, ["hostViews", "scripts"], "{granted:?}");
    let ran = result(&run(&agent, f.trusted).await);
    assert_eq!(ran["replies"], json!([]));
    // `script.load` answered the trusted source with its grants' summary.
    assert_eq!(ran["loaded"]["source"], json!({"calls": []}).to_string());
    assert_eq!(
        ran["loaded"]["grants"]["fs"][0]["root"],
        json!({"directory": "Granted"})
    );
    assert_eq!(ran["loaded"]["run"]["userInitiated"], true);
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trusted_script_stays_inside_its_grants() {
    let read =
        |p: &Path| json!({"op": "fs.readFile", "args": {"path": path(p), "encoding": "utf8"}});
    let f = fixture("plugins-scripts-grants", None, |at| {
        json!({"calls": [
            read(&at.granted.join("inside.txt")),
            read(&at.outside.join("secret.txt")),
            {"op": "fs.writeFile", "args": {"path": path(&at.granted.join("new.txt")), "content": "x", "encoding": "utf8", "createOnly": true}},
            {"op": "process.run", "args": {"command": "git", "args": ["rev-parse", "--is-inside-work-tree"], "cwd": path(at.cwd), "env": {}}},
            {"op": "process.run", "args": {"command": "hostname", "args": [], "cwd": path(at.cwd), "env": {}}},
            {"op": "shell.run", "args": {"shell": "sh", "script": "echo hi", "cwd": path(at.cwd), "env": {}}},
        ]})
    });
    let agent = f.env.start().await;
    agent.seeded().await;
    agent.enable().await;
    let ran = result(&run(&agent, f.trusted).await);
    let replies = ran["replies"].as_array().unwrap();
    // Inside the granted folder.
    assert_eq!(replies[0]["ok"]["content"], "inside\n", "{}", replies[0]);
    // Outside it, and writing where only reading is granted.
    assert_eq!(script_code(&replies[1]), "outsideScope", "{}", replies[1]);
    assert!(!replies[1].to_string().contains("secret"), "{}", replies[1]);
    assert_eq!(script_code(&replies[2]), "notGranted", "{}", replies[2]);
    assert!(!f.granted.join("new.txt").exists());
    // The granted program runs; another program and a shell do not.
    assert_eq!(replies[3]["ok"]["exitCode"], 0, "{}", replies[3]);
    assert_eq!(
        replies[3]["ok"]["stdout"].as_str().map(str::trim),
        Some("true"),
        "{}",
        replies[3]
    );
    assert_eq!(script_code(&replies[4]), "notGranted", "{}", replies[4]);
    assert_eq!(script_code(&replies[5]), "notGranted", "{}", replies[5]);
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_untrusted_script_never_runs() {
    let f = fixture("plugins-scripts-untrusted", None, |_| json!({"calls": []}));
    // An imported script: never trusted, no grants.
    let imported = Script::new(
        "Imported",
        json!({"calls": [{"op": "project.list", "args": {}}]}).to_string(),
    );
    add_script(&f.env, &imported, false);
    let agent = f.env.start().await;
    agent.seeded().await;
    agent.enable().await;
    let refused = run(&agent, imported.id).await;
    assert_eq!(
        refused.code.as_deref(),
        Some("script-needs-review"),
        "{refused:?}"
    );
    let missing = run(&agent, ScriptId::new()).await;
    assert_eq!(
        missing.code.as_deref(),
        Some("script-missing"),
        "{missing:?}"
    );
    agent.stop().await;
}

/// 4,096 calls in all (`runtime.hostCalls`), `script.load` the first,
/// whatever the broker's rate limit refused on the way; then the host
/// answers `throttled` with the script code `limit` itself, and the run
/// ends normally (`ok`: the host is not stopped).
///
/// The repeated call is `script.sleep` of 0 ms, a call that waits on the
/// agent and so starts a new segment of the continuous-CPU deadline
/// (`continuousMs`, `scripts::resets_deadline`): the budget is reached
/// however slow each round trip is. A loop of `script.log` would not start
/// one; it must reach the budget within a single 2 s segment, which a slow
/// runner misses (the guest traps with `Deadline` first, as the deadline
/// is meant to: `docs/scripts-bridge.md`, "Call budget and the
/// continuous-CPU deadline"; the host's `scripts_bridge` tests cover that
/// trap).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_call_budget_holds() {
    let f = fixture("plugins-scripts-budget", None, |_| {
        json!({
            "calls": [{"op": "script.log", "args": {"level": "info", "message": "x"}}],
            "repeat": {"request": {"op": "script.sleep", "args": {"ms": 0}}, "times": 5000, "until": "limit"},
        })
    });
    let agent = f.env.start().await;
    agent.seeded().await;
    agent.enable().await;
    // 4,096 calls: `script.load`, one `script.log` and 4,094 sleeps; the
    // 4,095th sleep is the host's `throttled` answer.
    let ran = result(&run(&agent, f.trusted).await);
    assert_eq!(ran["replies"][0], json!({"ok": null}), "{}", ran["replies"]);
    assert_eq!(ran["repeated"], 4095, "{}", ran["last"]);
    assert_eq!(ran["last"]["error"]["code"], "throttled", "{}", ran["last"]);
    assert_eq!(script_code(&ran["last"]), "limit");
    // The budget is per invocation: the next run gets all of it again.
    let again = result(&run(&agent, f.trusted).await);
    assert_eq!(again["repeated"], 4095, "{}", again["last"]);
    assert_eq!(script_code(&again["last"]), "limit");
    agent.stop().await;
}

/// The script's time limit (1.5 s) ends a sleep of a minute: the agent
/// answers `timedOut` when the run's time is up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_time_limit_holds() {
    let f = fixture("plugins-scripts-time-limit", None, |_| json!({"calls": []}));
    let mut slow = Script::new(
        "Slow",
        json!({"calls": [{"op": "script.sleep", "args": {"ms": 60000}}]}).to_string(),
    );
    slow.settings.timeout_ms = 1500;
    add_script(&f.env, &slow, true);
    let agent = f.env.start().await;
    agent.seeded().await;
    agent.enable().await;
    let started = Instant::now();
    let ran = result(&run(&agent, slow.id).await);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(15), "{took:?}");
    assert!(ran["loaded"]["remainingMs"].as_u64().unwrap() <= 1500);
    assert_eq!(script_code(&ran["replies"][0]), "timedOut", "{ran}");
    agent.stop().await;
}

/// A deletion the user confirms in the app's dialog: refused first with a
/// token (`needsConfirmation`), `script.confirm` shows the agent's plan to
/// the app, which confirms; the repeated call with the token deletes. The
/// token is single use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirmation_round_deletes_only_what_the_user_confirmed() {
    let remove = |p: &Path, token: bool| {
        let mut args = json!({"path": path(p), "recursive": true, "dryRun": false});
        if token {
            args["confirmation"] = json!("$confirmation");
        }
        json!({"op": "fs.remove", "args": args})
    };
    let f = fixture("plugins-scripts-confirm", None, |at| {
        let old = at.granted.join("old");
        json!({"calls": [
            remove(&old, false),
            {"op": "script.confirm", "args": {"token": "$confirmation"}},
            remove(&old, true),
            remove(&old, true),
        ]})
    });
    std::fs::create_dir_all(f.granted.join("old")).unwrap();
    std::fs::write(f.granted.join("old/a.txt"), "a").unwrap();
    // The script may delete inside the folder, after the user's
    // confirmation (the default).
    let store = support::open_store(&f.env.paths, &f.env.key);
    let profile = store.active_profile().unwrap().unwrap();
    let mut grants = store
        .script_trust(profile, f.trusted)
        .unwrap()
        .unwrap()
        .grants;
    grants.fs[0].access = FsAccess::Delete;
    store
        .set_script_grants(profile, f.trusted, &grants)
        .unwrap();
    drop(store);

    let agent = f.env.start().await;
    agent.seeded().await;
    agent.enable().await;
    // The app: it shows plugin dialogs and the user confirms.
    let mut app =
        deckpilot_ipc::AgentClient::connect(&f.env.paths, deckpilot_ipc::ClientKind::Desktop)
            .await
            .unwrap();
    app.subscribe_plugin_events_announcing(false, vec!["pluginDialogs".into()])
        .await
        .unwrap();
    let user = tokio::spawn(async move {
        loop {
            if let deckpilot_ipc::plugins::PluginEvent::DialogOpened { dialog } =
                app.next_plugin_event().await.unwrap()
            {
                assert_eq!(dialog.plugin, SCRIPTS.id);
                app.request(Request::AnswerPluginDialog {
                    dialog: dialog.id,
                    plugin: dialog.plugin,
                    answer: deckpilot_ipc::plugin_dialogs::DialogAnswer::Confirmed {
                        values: None,
                        selected: None,
                    },
                })
                .await
                .unwrap();
                return dialog.spec;
            }
        }
    });
    let ran = result(&run(&agent, f.trusted).await);
    let replies = ran["replies"].as_array().unwrap();
    assert_eq!(
        script_code(&replies[0]),
        "needsConfirmation",
        "{}",
        replies[0]
    );
    assert_eq!(replies[1]["ok"]["confirmed"], true, "{}", replies[1]);
    assert!(replies[2].get("ok").is_some(), "{}", replies[2]);
    assert!(!f.granted.join("old").exists());
    // Used once: the same token again is refused.
    assert!(replies[3].get("error").is_some(), "{}", replies[3]);
    let shown = tokio::time::timeout(Duration::from_secs(10), user)
        .await
        .unwrap()
        .unwrap();
    assert!(!shown.title.is_empty(), "{shown:?}");
    agent.stop().await;
}

/// Stopping the workflow run that runs a script ends the script's wait at
/// once (the run's interrupt), long before its own time limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_the_run_ends_the_script() {
    let f = fixture(
        "plugins-scripts-stop",
        None,
        |_| json!({"calls": [{"op": "script.sleep", "args": {"ms": 600_000}}]}),
    );
    let store = support::open_store(&f.env.paths, &f.env.key);
    let mut profile = store
        .load_profile(store.active_profile().unwrap().unwrap())
        .unwrap()
        .unwrap();
    let action = first_party::instance(
        &mut profile,
        SCRIPTS.id,
        "run",
        &[(
            "script",
            deckpilot_core::ParameterValue::Text(f.trusted.to_string()),
        )],
    );
    let workflow = support::graph_workflow(
        "Long script",
        support::graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "run", "type": "action", "action": action},
            ]),
            &json!([{"from": "start", "to": "run"}]),
        ),
    );
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    store.save_profile(&profile).unwrap();
    drop(store);

    let agent = f.env.start().await;
    agent.seeded().await;
    agent.enable().await;
    let Response::ExecutionStarted { execution } = agent
        .ok(Request::StartWorkflow {
            workflow: workflow_id,
        })
        .await
    else {
        panic!("startWorkflow")
    };
    // The script is waiting.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let stopped = Instant::now();
    agent
        .ok(Request::CancelExecution {
            execution: execution.id,
        })
        .await;
    let record = agent.finished(execution.id).await;
    assert!(
        stopped.elapsed() < Duration::from_secs(15),
        "{:?}",
        stopped.elapsed()
    );
    assert_eq!(
        record.summary.state,
        deckpilot_core::ExecutionState::Cancelled,
        "{record:#?}"
    );
    agent.stop().await;
}

/// #708 (decision OD-5): a workflow run captures its project when it
/// starts. A Scripts step after a question sees that project and its
/// repository's folder as the run captured them, like the run's own
/// templates, although the user switched to another project and moved
/// the folder while the run waited. A new run sees the new project.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // One scenario, in order.
async fn a_paused_run_s_script_keeps_the_run_s_project() {
    use deckpilot_core::graph::{Answer, NodeId};
    use deckpilot_core::{
        MachineConfig, MachineResourceBinding, Os, Project, ProjectKey, Repository, RepositoryId,
        RepositoryKey, ResourceKey, ResourceKind,
    };

    let mut profile = Profile::new("Work");
    for code in ["FRG", "PLG"] {
        let mut project = Project::new(ProjectKey::new(code).unwrap(), code);
        project.repositories.push(Repository {
            id: RepositoryId::new(),
            key: RepositoryKey::new("cms").unwrap(),
            name: "CMS".into(),
            resource: ResourceKey::new(format!("{}.cms", code.to_lowercase())).unwrap(),
            description: None,
            remotes: Vec::new(),
            ide: None,
            working_directory: None,
            commands: Vec::new(),
        });
        profile.projects.push(project);
    }
    let frg = profile.projects[0].id;
    let plg = profile.projects[1].id;
    profile.default_project = Some(frg);
    let script = Script::new(
        "Current project",
        // Sent as `repeat` once: its reply is the result's `last`, which
        // the run's record keeps (the start of the output).
        json!({"calls": [], "repeat": {
            "request": {"op": "project.repositories", "args": {}}, "times": 1,
        }})
        .to_string(),
    );
    let script_id = script.id;
    let action = first_party::instance(
        &mut profile,
        SCRIPTS.id,
        "run",
        &[(
            "script",
            deckpilot_core::ParameterValue::Text(script_id.to_string()),
        )],
    );
    let log = first_party::instance(
        &mut profile,
        "general",
        "log",
        &[(
            "message",
            deckpilot_core::ParameterValue::Template("{{ projects.current.key }}".into()),
        )],
    );
    let workflow = support::graph_workflow(
        "Ask, then script",
        support::graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "ask", "type": "question", "label": "Go?",
                 "prompt": "Go on?", "answer": {"type": "yesNo"}},
                {"id": "run", "type": "action", "action": action},
                {"id": "log", "type": "action", "action": log},
            ]),
            &json!([
                {"from": "start", "to": "ask"},
                {"from": "ask", "port": "true", "to": "run"},
                {"from": "run", "to": "log"},
            ]),
        ),
    );
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);

    let staging = support::TempDir::new("plugins-scripts-run-project-bundle");
    let env = Env::fixture(
        "plugins-scripts-run-project",
        SCRIPTS,
        &bundle(staging.path()),
        BundleClass::Default,
        Some((&profile, Some(frg))),
        None,
    )
    .with_projects(BundleClass::Default);
    let root = env.dir.path().join("files");
    for dir in ["frg-cms", "frg-moved", "plg-cms"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let root = plain(root.canonicalize().unwrap());
    let bind = |machine: &mut MachineConfig, key: &str, folder: &str| {
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new(key).unwrap(),
            kind: ResourceKind::Directory,
            value: root.join(folder).display().to_string(),
        });
    };
    let mut machine = MachineConfig::new(Os::current());
    bind(&mut machine, "frg.cms", "frg-cms");
    bind(&mut machine, "plg.cms", "plg-cms");
    let store = support::open_store(&env.paths, &env.key);
    store.save_machine_config(&machine).unwrap();
    store.create_script(profile.id, &script).unwrap();
    store
        .set_script_grants(
            profile.id,
            script_id,
            &ScriptGrants {
                projects_read: true,
                repositories_paths: true,
                ..ScriptGrants::default()
            },
        )
        .unwrap();
    drop(store);

    let agent = env.start().await;
    agent.seeded().await;
    agent.enable().await;
    agent.enable_plugin(first_party::PROJECTS.id).await;
    let Response::ExecutionStarted { execution } = agent
        .ok(Request::StartWorkflow {
            workflow: workflow_id,
        })
        .await
    else {
        panic!("startWorkflow")
    };
    let execution = execution.id;
    let waiting = agent.finished(execution).await;
    assert_eq!(
        waiting.summary.state,
        deckpilot_core::ExecutionState::Waiting,
        "{waiting:#?}"
    );

    // While the run waits: another project, and FRG's folder moved.
    agent.ok(Request::SelectProject { project: plg }).await;
    let store = support::open_store(&env.paths, &env.key);
    bind(&mut machine, "frg.cms", "frg-moved");
    store.save_machine_config(&machine).unwrap();
    drop(store);
    agent.ok(Request::ReloadConfiguration).await;

    let mut app =
        deckpilot_ipc::AgentClient::connect(&env.paths, deckpilot_ipc::ClientKind::Desktop)
            .await
            .unwrap();
    app.request(Request::AnswerInteraction {
        execution,
        node: NodeId::new("ask").unwrap(),
        answer: Answer::YesNo { value: true },
    })
    .await
    .unwrap();
    let run = agent.finished(execution).await;
    assert_eq!(
        run.summary.state,
        deckpilot_core::ExecutionState::Succeeded,
        "{run:#?}\n{}",
        agent.log()
    );
    // The run's template: the project it started with.
    assert_eq!(first_party::node(&run, "log").message, "FRG", "{run:#?}");
    // The script: the same project, its repository's folder as captured.
    let reply = last_reply(&run);
    assert_eq!(reply["project"]["key"], "FRG", "{reply}");
    assert_eq!(reply["project"]["id"], frg.to_string(), "{reply}");
    assert_eq!(
        reply["repositories"][0]["path"],
        root.join("frg-cms").display().to_string(),
        "{reply}"
    );

    // A new run started now: today's project, with its own folder.
    let Response::ExecutionStarted { execution } = agent
        .ok(Request::StartWorkflow {
            workflow: workflow_id,
        })
        .await
    else {
        panic!("startWorkflow")
    };
    let execution = execution.id;
    agent.finished(execution).await;
    app.request(Request::AnswerInteraction {
        execution,
        node: NodeId::new("ask").unwrap(),
        answer: Answer::YesNo { value: true },
    })
    .await
    .unwrap();
    let run = agent.finished(execution).await;
    assert_eq!(first_party::node(&run, "log").message, "PLG", "{run:#?}");
    let reply = last_reply(&run);
    assert_eq!(reply["project"]["key"], "PLG", "{reply}");
    assert_eq!(
        reply["repositories"][0]["path"],
        root.join("plg-cms").display().to_string(),
        "{reply}"
    );
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_of_1_13_refuses_scripts() {
    let f = fixture(
        "plugins-scripts-1-13",
        Some("1.13"),
        |_| json!({"calls": []}),
    );
    let agent = f.env.start().await;
    let deadline = Instant::now() + first_party::SETTLE;
    while !agent
        .log()
        .contains("needs plugin API ^1.14; this DeckPilot provides 1.13")
    {
        assert!(Instant::now() < deadline, "{}", agent.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(agent.summary().await.is_none(), "{}", agent.log());
    let Response::BundledPlugins { plugins } = agent.ok(Request::ListBundledPlugins).await else {
        panic!("bundled plugins expected");
    };
    let entry = plugins
        .iter()
        .find(|p| p.id == SCRIPTS.id)
        .unwrap_or_else(|| panic!("{plugins:?}"));
    assert_eq!(entry.status, BundledStatus::Incompatible, "{entry:?}");
    assert!(!entry.installable);
    agent.stop().await;
}
