//! `repository.open`: the grant of a `^1.13` manifest, runs the user
//! started, the project and repository the agent found, the IDE plan with
//! the user's settings (a fake executable; no IDE is ever started), the
//! refusals by code, and the audit without paths. Launches are recorded.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use deckpilot_core::Os;
use deckpilot_core::ide::{IdeKind as CoreIde, IdeSettings};
use deckpilot_core::launch::RecordingLauncher;
use deckpilot_plugin_abi::CapabilityRequest;
use deckpilot_plugin_abi::capability::{RunCause, RunContext, RunTrigger};
use deckpilot_plugin_broker::{Allowed, Broker, Decision, ManualClock, PluginId};
use deckpilot_plugin_supervisor::CapabilityExecutor;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::super::{
    Executor, Opener, OwnVariables, PrivilegedAudit, PrivilegedEntry, PublishedVariables, Transport,
};
use super::*;
use crate::service::plugin_projects::{ProjectEntry, ProjectHost, ProjectReply};

const PLUGIN: &str = "deckpilot.projects";
const GRANTS: &str = r#"[{"kind":"resources","open":true,"repositories":true}]"#;

/// The agent's side: answers every repository call with `target` (or
/// `refusal`), and records the calls.
#[derive(Debug)]
struct FakeAgent {
    calls: Mutex<Vec<ProjectCall>>,
    answer: Mutex<Result<RepositoryTarget, ProjectRefusal>>,
}

impl ProjectHost for FakeAgent {
    fn call(&self, _plugin: &str, call: ProjectCall) -> ProjectReply {
        self.calls.lock().unwrap().push(call);
        self.answer
            .lock()
            .unwrap()
            .clone()
            .map(|target| ProjectAnswer::Repository(Box::new(target)))
    }
}

struct Fixture {
    broker: Broker,
    clock: Arc<ManualClock>,
    agent: Arc<FakeAgent>,
    launcher: Arc<RecordingLauncher>,
    audit: Arc<Mutex<Vec<PrivilegedEntry>>>,
    #[cfg_attr(not(unix), allow(dead_code))] // used by the Unix-only launch tests
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(grants: &str) -> Self {
        let clock = Arc::new(ManualClock::default());
        let broker = Broker::new(
            Arc::new(deckpilot_plugin_broker::MemoryAudit::new(100)),
            clock.clone(),
            deckpilot_plugin_broker::RateLimits::default(),
        );
        broker
            .set_grants(
                &PluginId::new(PLUGIN).unwrap(),
                &deckpilot_plugin_broker::ApprovedPermissions::from_json(grants).unwrap(),
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        Self {
            broker,
            clock,
            agent: Arc::new(FakeAgent {
                calls: Mutex::new(Vec::new()),
                answer: Mutex::new(Err(ProjectRefusal::new("no-active-project", "none"))),
            }),
            launcher: Arc::new(RecordingLauncher::new()),
            audit: Arc::new(Mutex::new(Vec::new())),
            dir,
        }
    }

    #[cfg_attr(not(unix), allow(dead_code))] // used by the Unix-only launch tests
    /// A folder under the fixture's, created.
    fn folder(&self, relative: &str) -> PathBuf {
        let path = self.dir.path().join(relative);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg_attr(not(unix), allow(dead_code))] // used by the Unix-only launch tests
    /// A fake IDE executable (it is never run).
    fn executable(&self, relative: &str) -> PathBuf {
        let path = self.dir.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[cfg_attr(not(unix), allow(dead_code))] // used by the Unix-only launch tests
    fn answer(&self, answer: Result<RepositoryTarget, ProjectRefusal>) {
        *self.agent.answer.lock().unwrap() = answer;
    }

    fn executor(&self, run: RunContext) -> Executor {
        self.executor_with(run, self.launcher.clone())
    }

    fn executor_with(
        &self,
        run: RunContext,
        launcher: Arc<dyn deckpilot_core::launch::Launcher>,
    ) -> Executor {
        let (events, _) = broadcast::channel(4);
        let sink = self.audit.clone();
        let audit: PrivilegedAudit = Arc::new(move |entry: &PrivilegedEntry| {
            sink.lock().unwrap().push(entry.clone());
        });
        Executor::new(
            self.broker.clone(),
            "Projects".into(),
            events,
            Transport::Network,
            OwnVariables {
                store: PublishedVariables::default(),
                namespace: "plugins.deckpilot.projects".into(),
                generation: 0,
                declared: Vec::new(),
            },
            Opener::System,
        )
        .with_audit(audit)
        .with_launcher(Os::Linux, launcher)
        .with_projects(Some(self.agent.clone() as Arc<dyn ProjectHost>))
        .with_run(run)
    }

    /// One call as the supervisor makes it, a while after the last one.
    fn call(&self, executor: &mut Executor, args: &Value) -> CallResult {
        self.clock.advance(Duration::from_secs(60));
        let plugin = PluginId::new(PLUGIN).unwrap();
        let request: CapabilityRequest =
            serde_json::from_value(json!({"op": "repository.open", "args": args.clone()})).unwrap();
        let session = self.broker.session(plugin.clone());
        match session.authorize_in(&request, executor.run_context()) {
            Decision::Allow(allowed) => executor.execute(&plugin, &allowed),
            Decision::Deny(reason) => {
                CallResult::error(reason.call_error_code(), reason.to_string())
            }
        }
    }

    fn plans(&self) -> Vec<(String, Vec<String>)> {
        self.launcher
            .plans()
            .into_iter()
            .map(|plan| (plan.program, plan.args))
            .collect()
    }
}

fn key() -> RunContext {
    RunContext::direct(RunTrigger::Key)
}

#[cfg_attr(not(unix), allow(dead_code))] // used by the Unix-only launch tests
fn target(folder: Option<&Path>, ide: IdeSettings) -> RepositoryTarget {
    RepositoryTarget {
        project: ProjectEntry {
            id: "7d9e2b1c-0000-4000-8000-000000000001".into(),
            key: "PLG".into(),
            name: "PLG".into(),
        },
        id: "0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f60".into(),
        key: "www".into(),
        name: "WWW".into(),
        folder: folder.map(Path::to_path_buf),
        ide,
        working_directory: None,
    }
}

#[cfg_attr(not(unix), allow(dead_code))] // used by the Unix-only launch tests
fn phpstorm(executable: &Path, args: &[&str]) -> IdeSettings {
    IdeSettings {
        kind: CoreIde::PhpStorm,
        executable: Some(executable.display().to_string()),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

fn refused(result: &CallResult) -> (CallErrorCode, String) {
    match result {
        CallResult::Error(error) => (error.code, error.message.clone()),
        CallResult::Ok(value) => panic!("carried out: {value}"),
    }
}

#[cfg(unix)]
#[test]
fn opens_the_repository_in_its_ide_with_the_users_arguments() {
    let fx = Fixture::new(GRANTS);
    let folder = fx.folder("Projekty źródła/PLG/WWW");
    let ide = fx.executable("Tools dir/phpstorm.sh");
    fx.answer(Ok(target(Some(&folder), phpstorm(&ide, &["--wait"]))));
    let mut executor = fx.executor(key());
    let result = fx.call(&mut executor, &json!({"repository": "www"}));
    let CallResult::Ok(value) = result else {
        panic!("{result:?}");
    };
    assert_eq!(
        value,
        json!({
            "projectId": "7d9e2b1c-0000-4000-8000-000000000001",
            "projectKey": "PLG",
            "projectName": "PLG",
            "repositoryId": "0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f60",
            "repositoryKey": "www",
            "repositoryName": "WWW",
            "ide": "phpstorm",
        })
    );
    // One argv entry per argument, the folder last; no shell.
    assert_eq!(
        fx.plans(),
        [(
            ide.display().to_string(),
            vec!["--wait".to_owned(), folder.display().to_string()]
        )]
    );
    // The agent was asked for the key in the active project.
    assert_eq!(
        *fx.agent.calls.lock().unwrap(),
        [ProjectCall::Repository {
            project_id: None,
            repository: RepositoryRef::Key("www".into()),
        }]
    );
    // Audited by keys and kind, never a path.
    let audit = fx.audit.lock().unwrap();
    let record = &audit.last().unwrap().record;
    assert_eq!(record.op, "repository.open");
    assert_eq!(record.grant, "resources:open");
    assert_eq!(record.outcome, None);
    assert_eq!(
        record.details,
        [
            ("project", "PLG".to_owned()),
            ("repository", "www".to_owned()),
            ("ide", "phpstorm".to_owned()),
        ]
    );
}

#[cfg(unix)]
#[test]
fn the_working_directory_or_the_requests_path_is_opened_inside_the_folder() {
    let fx = Fixture::new(GRANTS);
    let folder = fx.folder("FRG/www");
    fx.folder("FRG/www/web/app");
    fx.folder("FRG/www/docs");
    let ide = fx.executable("code");
    let mut repository = target(
        Some(&folder),
        IdeSettings {
            kind: CoreIde::VsCode,
            executable: Some(ide.display().to_string()),
            args: Vec::new(),
        },
    );
    repository.working_directory = Some("web/app".into());
    fx.answer(Ok(repository.clone()));
    let mut executor = fx.executor(key());
    let result = fx.call(&mut executor, &json!({"repository": "www"}));
    assert!(
        matches!(&result, CallResult::Ok(v) if v["ide"] == "vscode"),
        "{result:?}"
    );
    let result = fx.call(&mut executor, &json!({"repository": "www", "path": "docs"}));
    assert!(matches!(result, CallResult::Ok(_)), "{result:?}");
    let opened: Vec<String> = fx
        .plans()
        .into_iter()
        .map(|(_, args)| args.last().unwrap().clone())
        .collect();
    assert_eq!(
        opened,
        [
            folder.join("web").join("app").display().to_string(),
            folder.join("docs").display().to_string()
        ]
    );

    // A link out of the folder is refused, by where it leads.
    let outside = fx.folder("elsewhere");
    std::os::unix::fs::symlink(&outside, folder.join("out")).unwrap();
    let result = fx.call(&mut executor, &json!({"repository": "www", "path": "out"}));
    let (code, message) = refused(&result);
    assert_eq!(code, CallErrorCode::Failed);
    assert!(message.starts_with("invalid-path: "), "{message}");
    assert!(
        !message.contains(&*outside.display().to_string()),
        "{message}"
    );
    // A missing one is `not-found`.
    let result = fx.call(&mut executor, &json!({"repository": "www", "path": "gone"}));
    assert!(refused(&result).1.starts_with("not-found: "));
    assert_eq!(fx.plans().len(), 2);
}

#[cfg(unix)]
#[test]
fn each_failure_has_its_code_and_names_no_path() {
    let fx = Fixture::new(GRANTS);
    let ide = fx.executable("phpstorm");
    let folder = fx.folder("Shared/cms");
    let cases = [
        (
            Err(ProjectRefusal::new(
                "repository-not-in-project",
                "Shared has no repository `www`",
            )),
            "repository-not-in-project: Shared has no repository `www`",
        ),
        (
            Err(ProjectRefusal::new(
                "no-active-project",
                "no project is active",
            )),
            "no-active-project: ",
        ),
        (
            Err(ProjectRefusal::new(
                "project-not-in-profile",
                "the project is not one of the active profile's",
            )),
            "project-not-in-profile: ",
        ),
        (
            Ok(target(None, phpstorm(&ide, &[]))),
            "repository-unbound: `www` of PLG has no folder on this computer",
        ),
        (
            Ok(target(
                Some(&fx.dir.path().join("gone")),
                phpstorm(&ide, &[]),
            )),
            "not-found: ",
        ),
        (
            Ok(target(
                Some(&folder),
                phpstorm(&fx.dir.path().join("no-such-ide"), &[]),
            )),
            "ide-not-found: ",
        ),
        (
            Ok(target(Some(Path::new("relative/www")), phpstorm(&ide, &[]))),
            "invalid-path: ",
        ),
    ];
    let mut executor = fx.executor(key());
    for (answer, expected) in cases {
        fx.answer(answer);
        let result = fx.call(&mut executor, &json!({"repository": "www"}));
        let (code, message) = refused(&result);
        assert_eq!(code, CallErrorCode::Failed, "{message}");
        assert!(message.starts_with(expected), "{message} / {expected}");
        assert!(
            !message.contains(&*fx.dir.path().display().to_string()),
            "{message}"
        );
    }
    assert_eq!(fx.plans(), Vec::new());
    let audit = fx.audit.lock().unwrap();
    assert!(audit.iter().all(|e| e.record.outcome.is_some()));
}

#[test]
fn only_a_run_the_user_started_and_only_with_the_grant() {
    // `resources:open` of an older manifest, `resources` without `open`.
    for grants in [
        r#"[{"kind":"resources","open":true}]"#,
        r#"[{"kind":"resources","paths":true}]"#,
    ] {
        let fx = Fixture::new(grants);
        let mut executor = fx.executor(key());
        let (code, _) = refused(&fx.call(&mut executor, &json!({"repository": "www"})));
        assert_eq!(code, CallErrorCode::NotPermitted, "{grants}");
        assert!(fx.agent.calls.lock().unwrap().is_empty());
    }

    let fx = Fixture::new(GRANTS);
    for run in [
        RunContext::workflow(RunCause::Schedule, None),
        RunContext::workflow(RunCause::Event, None),
        RunContext::unknown(),
    ] {
        let mut executor = fx.executor(run);
        let (code, _) = refused(&fx.call(&mut executor, &json!({"repository": "www"})));
        assert_eq!(code, CallErrorCode::NotPermitted);
        // The executor checks again, whatever the broker decided.
        let allowed = Allowed::RepositoryOpen {
            request: serde_json::from_value(json!({"repository": "www"})).unwrap(),
        };
        let (code, message) = refused(&executor.execute(&PluginId::new(PLUGIN).unwrap(), &allowed));
        assert_eq!(code, CallErrorCode::NotPermitted);
        assert!(message.starts_with("not-permitted: "), "{message}");
    }
    assert!(fx.agent.calls.lock().unwrap().is_empty());
    assert_eq!(fx.plans(), Vec::new());
}

#[test]
fn a_workflow_run_asks_for_the_runs_project_unless_one_is_named() {
    let fx = Fixture::new(GRANTS);
    let resources = super::super::resources::InvocationResources {
        project: Some(super::super::resources::ProjectResources {
            id: "run-project".into(),
            roles: std::collections::BTreeMap::new(),
        }),
        ..Default::default()
    };
    let (mut executor, _) = fx
        .executor(RunContext::workflow(RunCause::User, None))
        .with_resources(
            PLUGIN,
            "0.3.0",
            std::collections::BTreeMap::new(),
            resources,
        );
    let _ = fx.call(
        &mut executor,
        &json!({"repositoryId": "0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f60"}),
    );
    let _ = fx.call(
        &mut executor,
        &json!({"repository": "cms", "projectId": "other"}),
    );
    assert_eq!(
        *fx.agent.calls.lock().unwrap(),
        [
            ProjectCall::InRun {
                project: Some("run-project".into()),
                call: Box::new(ProjectCall::Repository {
                    project_id: None,
                    repository: RepositoryRef::Id("0f3a6c2e-91b4-4d7e-8a55-2c1d9e4b7f60".into()),
                }),
            },
            ProjectCall::Repository {
                project_id: Some("other".into()),
                repository: RepositoryRef::Key("cms".into()),
            },
        ]
    );
}

#[cfg_attr(not(unix), allow(dead_code))] // used by the Unix-only launch tests
/// A launcher whose every start fails as `kind`, naming the program.
#[derive(Debug)]
struct FailingLauncher(std::io::ErrorKind);

impl deckpilot_core::launch::Launcher for FailingLauncher {
    fn launch(
        &self,
        plan: &deckpilot_core::launch::LaunchPlan,
    ) -> Result<(), deckpilot_core::launch::LaunchError> {
        Err(deckpilot_core::launch::LaunchError::Spawn {
            program: plan.program.clone(),
            source: std::io::Error::new(self.0, format!("{} {:?}", plan.program, plan.args)),
        })
    }
}

/// A launch that fails reaches the plugin with a code and the
/// repository's key and project's name only: never the program, its
/// arguments or the folder.
#[cfg(unix)]
#[test]
fn a_failed_launch_names_no_path() {
    let fx = Fixture::new(GRANTS);
    let folder = fx.folder("Projekty źródła/PLG/WWW");
    let ide = fx.executable("Tools dir/phpstorm.sh");
    fx.answer(Ok(target(Some(&folder), phpstorm(&ide, &["--wait"]))));
    for (kind, code) in [
        (std::io::ErrorKind::NotFound, "ide-not-found"),
        (std::io::ErrorKind::PermissionDenied, "ide-not-found"),
        (std::io::ErrorKind::Other, "open-failed"),
    ] {
        let mut executor = fx.executor_with(key(), Arc::new(FailingLauncher(kind)));
        let (call, message) = refused(&fx.call(&mut executor, &json!({"repository": "www"})));
        assert_eq!(call, CallErrorCode::Failed, "{message}");
        assert!(message.starts_with(&format!("{code}: ")), "{message}");
        for leaked in [
            fx.dir.path().display().to_string(),
            "phpstorm.sh".to_owned(),
            "--wait".to_owned(),
            "Projekty".to_owned(),
        ] {
            assert!(!message.contains(&leaked), "{message} contains {leaked}");
        }
        let audit = fx.audit.lock().unwrap();
        assert_eq!(audit.last().unwrap().record.outcome, Some(code));
    }
}
