use tauri::State;

use serde::{Deserialize, Serialize};

use deckpilot_core::graph::{Conversion, GraphIssue, from_steps};
use deckpilot_core::{
    ContextIssue, DeleteOptions, Profile, ProfileId, ProfileIssue, ReferenceFingerprint, Usage,
    WorkSessionWorkflows, Workflow, WorkflowId,
};

use super::reload::Saved;
use super::{modify_profile, modify_profile_and_reload};
use crate::error::{CommandError, CommandResult, Param};
use crate::state::{AppState, WORKFLOWS_PLUGIN, load_profile};

/// Workflow management belongs to the Workflows plugin
/// (`deckpilot.workflows`, decisions D1/D6 of 2026-11-20) and is refused
/// while it is off, except for step workflows without a graph: those are
/// the key editor's Multi Actions, a core feature that keeps working with
/// the plugin off. Keys and gestures that start a graph workflow are kept
/// and do not run while the plugin is off (the agent refuses them, code
/// `workflowPluginOff`); they run again once it is on. No workflow is ever
/// deleted because the plugin is off.
fn require_workflows(state: &AppState, workflow: Option<&Workflow>) -> CommandResult<()> {
    if workflow.is_some_and(|w| w.graph.is_none()) {
        return Ok(());
    }
    state.require_feature(WORKFLOWS_PLUGIN)
}

/// Problems of a workflow's graph, as the engine sees them, for the editor
/// to show on the nodes. The workflow does not have to be saved.
#[tauri::command]
pub fn validate_workflow_graph(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow: Workflow,
) -> CommandResult<Vec<GraphIssue>> {
    state.require_feature(WORKFLOWS_PLUGIN)?;
    let profile = load_profile(&*state.store()?, profile_id)?;
    Ok(workflow.graph_issues(&profile, &state.actions()))
}

/// The graph form of a workflow's steps, with notes where it behaves
/// differently. Nothing is saved: the editor stores the graph when the user
/// saves, and the steps are kept.
#[tauri::command]
pub fn convert_workflow(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow: Workflow,
) -> CommandResult<Conversion> {
    state.require_feature(WORKFLOWS_PLUGIN)?;
    let profile = load_profile(&*state.store()?, profile_id)?;
    Ok(from_steps(&workflow, &profile))
}

/// A saved workflow, with its steps or nodes whose action is not meant
/// for a Multi Action step or a workflow node (`deckpilot_core::contexts`),
/// each marked `stored` when it was saved before. Serialized as the
/// workflow with a `contextIssues` field, left out when empty, so the
/// frontend reads it as before.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedWorkflow {
    #[serde(flatten)]
    workflow: Workflow,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    context_issues: Vec<ContextIssue>,
    /// Steps or nodes that need configuration
    /// (`deckpilot_core::completeness`): saved, refused when they run.
    /// Left out when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    incomplete: Vec<deckpilot_core::IncompleteUse>,
}

/// Creates or replaces a workflow after validating it. Returns once the
/// agent has read it, so it can be started right away. A graph workflow
/// needs the Workflows plugin, and so does replacing one; a step workflow
/// (Multi Action) does not. Uses outside an action's contexts are reported
/// and never refused.
#[tauri::command]
pub async fn save_workflow(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow: Workflow,
) -> CommandResult<Saved<SavedWorkflow>> {
    require_workflows(&state, Some(&workflow))?;
    if workflow.graph.is_none() {
        // Turning a graph back into steps is managing a workflow too.
        let profile = load_profile(&*state.store()?, profile_id)?;
        if let Some(existing) = profile.workflow(workflow.id) {
            require_workflows(&state, Some(existing))?;
        }
    }
    let mut workflow = workflow;
    super::trim_in_place(&mut workflow.name);
    super::trim_in_place(&mut workflow.description);
    // Format 1 unless a construct of format 2 is used, whatever the window
    // sent: an untouched workflow stays readable by older versions.
    normalize(&mut workflow);
    modify_profile_and_reload(&state, profile_id, |profile| {
        let actions = state.actions();
        let issues = workflow.validate(profile, &actions);
        if !issues.is_empty() {
            return Err(CommandError::Invalid(issues.join("\n")));
        }
        let context_issues =
            workflow.context_issues(profile.workflow(workflow.id), profile, &actions);
        let incomplete =
            deckpilot_core::completeness::workflow_incomplete(&workflow, profile, &actions);
        match profile.workflows.iter_mut().find(|w| w.id == workflow.id) {
            Some(existing) => *existing = workflow.clone(),
            None => profile.workflows.push(workflow.clone()),
        }
        Ok(SavedWorkflow {
            workflow,
            context_issues,
            incomplete,
        })
    })
    .await
}

#[tauri::command]
pub fn duplicate_workflow(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
    name: String,
) -> CommandResult<Workflow> {
    modify_profile(&state, profile_id, |profile| {
        let mut copy = profile
            .workflow(workflow_id)
            .ok_or(CommandError::NotFound("workflow"))?
            .clone();
        require_workflows(&state, Some(&copy))?;
        copy.id = WorkflowId::new();
        name.trim().clone_into(&mut copy.name);
        if copy.name.is_empty() {
            return Err(CommandError::invalid(
                "workflowNameEmpty",
                "workflow name must not be empty",
            ));
        }
        profile.workflows.push(copy.clone());
        Ok(copy)
    })
}

/// What the user confirmed when deleting a referenced workflow: the
/// fingerprint of the references they were shown
/// ([`deckpilot_core::ReferenceFingerprint`]) and whether the keys and
/// gestures that start it are cleared too.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteConfirmation {
    fingerprint: String,
    #[serde(default)]
    clear_bindings: bool,
    /// Also clear the Work Session settings that name it. Without it, a
    /// workflow a Work Session setting names is not deleted.
    #[serde(default)]
    clear_work_session: bool,
}

/// The workflows the profile's Work Session settings name.
pub(crate) fn session_workflows(
    settings: &deckpilot_storage::work_sessions::WorkSessionSettings,
) -> WorkSessionWorkflows {
    WorkSessionWorkflows {
        start: settings.start_workflow,
        verification: settings.verification_workflow,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The refusal of a delete that needs (another) confirmation: the
/// references as they are now and their fingerprint, for the dialog to
/// list and send back.
fn needs_confirmation(
    reason: &'static str,
    message: &str,
    usages: &[Usage],
    fingerprint: &ReferenceFingerprint,
) -> CommandError {
    CommandError::invalid_with(
        reason,
        message,
        [
            ("count", usages.len().into()),
            (
                "usages",
                Param::Data(serde_json::to_value(usages).unwrap_or_default()),
            ),
            ("fingerprint", fingerprint.to_string().into()),
        ],
    )
}

/// Deletes a workflow: a graph workflow only while the Workflows plugin
/// is on, a step workflow (Multi Action) always.
///
/// - Without `confirm`, a workflow that something refers to (keys and
///   gestures, Call and Loop nodes, Random and Switch actions, the Work
///   Session settings: `Profile::workflow_references_with`) is refused
///   with `workflowInUse`, which lists the references (`params.usages`)
///   and their `params.fingerprint`. One nothing refers to is deleted as
///   before.
/// - With `confirm`, it is deleted if its references are still those the
///   fingerprint names, else refused with `workflowReferencesChanged`
///   (with the current list and fingerprint). Keys and gestures that start
///   it stay and show "Workflow missing" unless `clearBindings` asks to
///   remove them. A Work Session start or verification workflow is never
///   cleared implicitly: without `clearWorkSession` the delete is refused
///   with `workflowInWorkSession`. Graphs and action parameters are never
///   edited.
///
/// The profile and the Work Session settings are checked and written in
/// one transaction. Returns once the agent has read the change, with how
/// many key and gesture bindings and Work Session settings were cleared.
#[tauri::command]
pub async fn delete_workflow(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
    confirm: Option<DeleteConfirmation>,
) -> CommandResult<Saved<DeletedView>> {
    let value = {
        let store = state.store()?;
        store.modify_profile_with_work_session(profile_id, now_ms(), |profile, settings| {
            require_workflows(&state, profile.workflow(workflow_id))?;
            let mut session = session_workflows(settings);
            let done = delete_in(profile, workflow_id, confirm.as_ref(), &mut session)?;
            settings.start_workflow = session.start;
            settings.verification_workflow = session.verification;
            Ok::<_, CommandError>(done)
        })?
    };
    let agent_reload =
        super::reload::reload_agent(&state.paths, super::reload::RELOAD_TIMEOUT).await;
    Ok(Saved {
        value,
        agent_reload,
    })
}

/// What a delete did: the key and gesture bindings it cleared.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeletedView {
    cleared: usize,
    cleared_work_session: usize,
}

fn delete_in(
    profile: &mut Profile,
    workflow_id: WorkflowId,
    confirm: Option<&DeleteConfirmation>,
    session: &mut WorkSessionWorkflows,
) -> CommandResult<DeletedView> {
    if profile.workflow(workflow_id).is_none() {
        return Err(CommandError::NotFound("workflow"));
    }
    let usages = profile.workflow_references_with(workflow_id, session);
    let current = ReferenceFingerprint::of(&usages);
    match confirm {
        None if usages.is_empty() => {
            profile.delete_workflow(workflow_id)?;
            Ok(DeletedView {
                cleared: 0,
                cleared_work_session: 0,
            })
        }
        None => Err(needs_confirmation(
            "workflowInUse",
            &format!(
                "the workflow is still used in {} place(s); confirm to delete it",
                usages.len()
            ),
            &usages,
            &current,
        )),
        Some(confirm) => {
            let expected = ReferenceFingerprint::new(confirm.fingerprint.clone());
            let options = DeleteOptions {
                clear_bindings: confirm.clear_bindings,
                clear_work_session: confirm.clear_work_session,
            };
            match profile.delete_workflow_confirmed(workflow_id, &expected, options, session) {
                Ok(deleted) => Ok(DeletedView {
                    cleared: deleted.cleared.len(),
                    cleared_work_session: deleted.cleared_work_session.len(),
                }),
                Err(ProfileIssue::UsedByWorkSession) => Err(needs_confirmation(
                    "workflowInWorkSession",
                    "the Work Session settings use the workflow; also clear them to delete it",
                    &usages,
                    &current,
                )),
                Err(ProfileIssue::ReferencesChanged) => Err(needs_confirmation(
                    "workflowReferencesChanged",
                    "what uses the workflow changed since you confirmed; review it again",
                    &usages,
                    &current,
                )),
                Err(other) => Err(other.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_core::{
        ActionContext, ActionInstanceId, BindingTarget, ContextIssue, ContextSite, ControlBinding,
        DeviceLayout, IncompatibilityReason, OnFailure, Trigger,
    };
    use deckpilot_device::{ControlId, DeviceModelId, models};

    use super::*;
    use crate::commands::reload::AgentReload;

    /// Work, with Deploy on keys 0 and 1 and called by a Multi Action
    /// Switch's state (an action parameter).
    fn referenced() -> (Profile, WorkflowId) {
        let mut profile = Profile::new("Work");
        let deploy = Workflow::new("Deploy");
        let id = deploy.id;
        profile.workflows.push(deploy);
        let mut layout = DeviceLayout::new("Main", DeviceModelId::new(models::STREAM_DECK_MK2_ID));
        for index in [0, 1] {
            layout.pages[0].bindings.push(ControlBinding::new(
                ControlId::Key { index },
                Trigger::Press,
                BindingTarget::Workflow { workflow: id },
            ));
        }
        profile.layouts.push(layout);
        profile.actions.push(deckpilot_core::ActionInstance {
            id: ActionInstanceId::new(),
            name: "Switch".into(),
            action_type: deckpilot_core::ActionTypeId::new("deck.multi-switch").unwrap(),
            parameters: deckpilot_core::ActionParameters::new().with(
                "states",
                deckpilot_core::ParameterValue::Text(format!("workflow:{id}")),
            ),
            description: String::new(),
            icon: None,
            label: None,
        });
        (profile, id)
    }

    fn payload(error: &CommandError) -> serde_json::Value {
        serde_json::to_value(error).unwrap()
    }

    fn confirm(fingerprint: &str, clear_bindings: bool) -> DeleteConfirmation {
        DeleteConfirmation {
            fingerprint: fingerprint.to_owned(),
            clear_bindings,
            clear_work_session: false,
        }
    }

    #[test]
    fn a_work_session_workflow_is_deleted_only_when_its_setting_is_cleared_too() {
        let (mut profile, id) = referenced();
        let mut session = WorkSessionWorkflows {
            start: None,
            verification: Some(id),
        };
        // Listed with the other references.
        let refused = payload(&delete_in(&mut profile, id, None, &mut session).unwrap_err());
        assert_eq!(refused["code"], "invalid.workflowInUse");
        assert_eq!(refused["params"]["count"], 4);
        assert_eq!(
            refused["params"]["usages"][3],
            serde_json::json!({ "type": "workSessionSetting", "setting": "verificationWorkflow" })
        );
        let fingerprint = refused["params"]["fingerprint"]
            .as_str()
            .unwrap()
            .to_owned();
        // Clearing the keys is not enough: never cleared implicitly.
        let before = (profile.clone(), session);
        let refused = payload(
            &delete_in(
                &mut profile,
                id,
                Some(&confirm(&fingerprint, true)),
                &mut session,
            )
            .unwrap_err(),
        );
        assert_eq!(refused["code"], "invalid.workflowInWorkSession");
        assert_eq!((profile.clone(), session), before);
        // Ticked: deleted, the setting cleared, the keys kept.
        let ticked = DeleteConfirmation {
            fingerprint,
            clear_bindings: false,
            clear_work_session: true,
        };
        let done = delete_in(&mut profile, id, Some(&ticked), &mut session).unwrap();
        assert_eq!(
            done,
            DeletedView {
                cleared: 0,
                cleared_work_session: 1
            }
        );
        assert_eq!(session, WorkSessionWorkflows::default());
        assert_eq!(profile.layouts[0].pages[0].bindings.len(), 2);
    }

    #[test]
    fn deleting_a_referenced_workflow_lists_every_reference_first() {
        let (mut profile, id) = referenced();
        let before = profile.clone();
        let refused = payload(
            &delete_in(&mut profile, id, None, &mut WorkSessionWorkflows::default()).unwrap_err(),
        );
        assert_eq!(refused["code"], "invalid.workflowInUse");
        assert_eq!(refused["params"]["count"], 3);
        let usages = refused["params"]["usages"].as_array().unwrap();
        let kinds: Vec<&str> = usages.iter().map(|u| u["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["layoutBinding", "layoutBinding", "actionParameter"]);
        assert_eq!(usages[0]["trigger"]["type"], "press");
        assert_eq!(
            refused["params"]["fingerprint"],
            profile.workflow_fingerprint(id).to_string()
        );
        assert_eq!(profile, before);
    }

    #[test]
    fn a_confirmed_delete_is_guarded_and_clears_keys_only_when_asked() {
        // Kept keys: they show "Workflow missing".
        let (mut profile, id) = referenced();
        let fingerprint = profile.workflow_fingerprint(id).to_string();
        let done = delete_in(
            &mut profile,
            id,
            Some(&confirm(&fingerprint, false)),
            &mut WorkSessionWorkflows::default(),
        )
        .unwrap();
        assert_eq!(
            done,
            DeletedView {
                cleared: 0,
                cleared_work_session: 0
            }
        );
        assert!(profile.workflow(id).is_none());
        assert_eq!(profile.layouts[0].pages[0].bindings.len(), 2);
        assert_eq!(profile.actions.len(), 1);

        // Cleared keys; the Switch's parameter is never edited.
        let (mut profile, id) = referenced();
        let fingerprint = profile.workflow_fingerprint(id).to_string();
        let parameters = profile.actions[0].parameters.clone();
        let done = delete_in(
            &mut profile,
            id,
            Some(&confirm(&fingerprint, true)),
            &mut WorkSessionWorkflows::default(),
        )
        .unwrap();
        assert_eq!(
            done,
            DeletedView {
                cleared: 2,
                cleared_work_session: 0
            }
        );
        assert_eq!(profile.layouts[0].pages[0].bindings, Vec::new());
        assert_eq!(profile.actions[0].parameters, parameters);

        // The references changed between the preview and the confirmation.
        let (mut profile, id) = referenced();
        let fingerprint = profile.workflow_fingerprint(id).to_string();
        profile.layouts[0].pages[0]
            .bindings
            .push(ControlBinding::new(
                ControlId::Key { index: 7 },
                Trigger::LongPress,
                BindingTarget::Workflow { workflow: id },
            ));
        let before = profile.clone();
        let refused = payload(
            &delete_in(
                &mut profile,
                id,
                Some(&confirm(&fingerprint, true)),
                &mut WorkSessionWorkflows::default(),
            )
            .unwrap_err(),
        );
        assert_eq!(refused["code"], "invalid.workflowReferencesChanged");
        assert_eq!(refused["params"]["count"], 4);
        assert_eq!(
            refused["params"]["fingerprint"],
            profile.workflow_fingerprint(id).to_string()
        );
        assert_eq!(profile, before);
    }

    #[test]
    fn an_unreferenced_workflow_is_deleted_as_before() {
        let mut profile = Profile::new("Work");
        let alone = Workflow::new("Alone");
        let id = alone.id;
        profile.workflows.push(alone);
        assert_eq!(
            delete_in(
                &mut profile.clone(),
                id,
                None,
                &mut WorkSessionWorkflows::default()
            )
            .unwrap(),
            DeletedView {
                cleared: 0,
                cleared_work_session: 0
            }
        );
        let empty = ReferenceFingerprint::of(&[]).to_string();
        assert_eq!(
            delete_in(
                &mut profile,
                id,
                Some(&confirm(&empty, true)),
                &mut WorkSessionWorkflows::default()
            )
            .unwrap(),
            DeletedView {
                cleared: 0,
                cleared_work_session: 0
            }
        );
        assert_eq!(
            payload(
                &delete_in(&mut profile, id, None, &mut WorkSessionWorkflows::default())
                    .unwrap_err()
            )["code"],
            "notFound.workflow"
        );
    }

    #[test]
    fn the_confirmation_reads_as_the_app_sends_it() {
        let confirm: DeleteConfirmation = serde_json::from_value(
            serde_json::json!({ "fingerprint": "f", "clearBindings": true }),
        )
        .unwrap();
        assert!(confirm.clear_bindings);
        let confirm: DeleteConfirmation =
            serde_json::from_value(serde_json::json!({ "fingerprint": "f" })).unwrap();
        assert!(!confirm.clear_bindings);
        assert!(!confirm.clear_work_session);
    }

    fn workflow() -> Workflow {
        Workflow::new("Steps").step(ActionInstanceId::new(), OnFailure::Stop)
    }

    /// Without issues, a save answers exactly what it did before
    /// `contextIssues` existed: the workflow and `agentReload`, flattened.
    #[test]
    fn a_saved_workflow_without_issues_serializes_as_before() {
        let workflow = workflow();
        let before = serde_json::to_value(Saved {
            value: workflow.clone(),
            agent_reload: AgentReload::Applied,
        })
        .unwrap();
        let now = serde_json::to_value(Saved {
            value: SavedWorkflow {
                workflow: workflow.clone(),
                context_issues: Vec::new(),
                incomplete: Vec::new(),
            },
            agent_reload: AgentReload::Applied,
        })
        .unwrap();
        assert_eq!(now, before);
        assert!(now.get("contextIssues").is_none());

        // With one, only the field is added.
        let action = workflow.steps[0].action;
        let mut reported = serde_json::to_value(Saved {
            value: SavedWorkflow {
                workflow,
                context_issues: vec![ContextIssue {
                    site: ContextSite::Step { index: 0 },
                    action,
                    reason: IncompatibilityReason::ContextUnsupported {
                        context: ActionContext::Sequence,
                        supported: vec![ActionContext::Key, ActionContext::Gesture],
                    },
                    stored: false,
                }],
                incomplete: Vec::new(),
            },
            agent_reload: AgentReload::Applied,
        })
        .unwrap();
        let issues = reported.as_object_mut().unwrap().remove("contextIssues");
        assert_eq!(reported, before);
        assert_eq!(
            issues,
            Some(serde_json::json!([{
                "site": { "kind": "step", "index": 0 },
                "action": action,
                "reason": {
                    "type": "contextUnsupported",
                    "context": "sequence",
                    "supported": ["key", "gesture"],
                },
                "stored": false,
            }]))
        );
    }
}

// --- Revisions and enabling (protocol 26, docs/workflow-graphs.md
// "Revisions"). The agent keeps the revisions of the active profile's
// workflows; every request names a workflow of that profile. The commands
// are thin: what they send (`RevisionOp::request`) and how an answer reads
// (`revisions_answer`, `revision_answer`) are plain functions, tested below.

use deckpilot_ipc::workflows::{MAX_WORKFLOW_FILE_BYTES, WorkflowFileImport, WorkflowRevisionInfo};
use deckpilot_ipc::{ClientError, Request, Response};
use deckpilot_storage::ConfigStore as _;

use crate::agent;

/// Revisions belong to the active profile, which is what the agent runs.
fn require_active(state: &AppState, profile_id: ProfileId) -> CommandResult<()> {
    state.require_feature(WORKFLOWS_PLUGIN)?;
    active_matches(state.store()?.active_profile()?, profile_id)
}

fn active_matches(active: Option<ProfileId>, profile_id: ProfileId) -> CommandResult<()> {
    if active == Some(profile_id) {
        Ok(())
    } else {
        Err(CommandError::invalid(
            "profileNotActive",
            "the profile is not active",
        ))
    }
}

/// What a command asks the agent about one workflow.
#[derive(Debug)]
enum RevisionOp {
    List,
    Get {
        revision: u32,
    },
    SaveDraft {
        workflow: Box<Workflow>,
    },
    Publish {
        note: Option<String>,
    },
    Discard,
    Restore {
        revision: u32,
    },
    SetEnabled {
        enabled: bool,
    },
    /// The head (`None`) or `revision` (0: the draft) as a workflow file.
    Export {
        revision: Option<u32>,
    },
}

impl RevisionOp {
    fn request(self, workflow: WorkflowId) -> Request {
        match self {
            Self::List => Request::ListWorkflowRevisions { workflow },
            Self::Get { revision } => Request::GetWorkflowRevision { workflow, revision },
            Self::SaveDraft { mut workflow } => {
                // Its graph is written in the oldest format that holds it.
                normalize(&mut workflow);
                Request::SaveWorkflowDraft {
                    workflow,
                    note: None,
                }
            }
            Self::Publish { note } => Request::PublishWorkflowDraft { workflow, note },
            Self::Discard => Request::DiscardWorkflowDraft { workflow },
            Self::Restore { revision } => Request::RestoreWorkflowRevision { workflow, revision },
            Self::SetEnabled { enabled } => Request::SetWorkflowEnabled { workflow, enabled },
            Self::Export { revision } => Request::ExportWorkflowFile { workflow, revision },
        }
    }
}

/// Writes the graph in the oldest format that holds it (`required_version`),
/// whatever version the window sent.
fn normalize(workflow: &mut Workflow) {
    if let Some(graph) = workflow.graph.as_mut() {
        graph.normalize_version();
    }
}

fn agent_not_running() -> CommandError {
    CommandError::invalid(
        "workflowRevisionsAgentNotRunning",
        "start the DeckPilot agent to use workflow revisions",
    )
}

/// The workflow's revisions as the agent answers them.
fn revisions_answer(
    answer: Result<Response, ClientError>,
) -> CommandResult<Vec<WorkflowRevisionInfo>> {
    match answer {
        Ok(Response::WorkflowRevisions { revisions }) => Ok(revisions),
        Ok(other) => Err(super::agent::unexpected(&other)),
        Err(ClientError::NotRunning) => Err(agent_not_running()),
        Err(error) => Err(error.into()),
    }
}

/// The agent's answer to `setWorkflowEnabled`: a plain `ok` (the workflow's
/// revisions do not change), then read again with `listWorkflowRevisions`
/// (`None`). A list in its place is taken as it is.
fn enabled_answer(
    answer: Result<Response, ClientError>,
) -> CommandResult<Option<Vec<WorkflowRevisionInfo>>> {
    match answer {
        Ok(Response::Ok) => Ok(None),
        other => revisions_answer(other).map(Some),
    }
}

/// One revision (or the draft) with its definition.
#[derive(Debug, Serialize)]
pub struct RevisionWithWorkflow {
    info: WorkflowRevisionInfo,
    workflow: Workflow,
}

fn revision_answer(answer: Result<Response, ClientError>) -> CommandResult<RevisionWithWorkflow> {
    match answer {
        Ok(Response::WorkflowRevision { info, workflow }) => Ok(RevisionWithWorkflow {
            info,
            workflow: *workflow,
        }),
        Ok(other) => Err(super::agent::unexpected(&other)),
        Err(ClientError::NotRunning) => Err(agent_not_running()),
        Err(error) => Err(error.into()),
    }
}

async fn ask(
    state: &AppState,
    profile_id: ProfileId,
    workflow: WorkflowId,
    op: RevisionOp,
) -> CommandResult<Result<Response, ClientError>> {
    require_active(state, profile_id)?;
    Ok(agent::request(&state.paths, op.request(workflow)).await)
}

/// The workflow's revisions, newest first, its draft included.
#[tauri::command]
pub async fn list_workflow_revisions(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
) -> CommandResult<Vec<WorkflowRevisionInfo>> {
    revisions_answer(ask(&state, profile_id, workflow_id, RevisionOp::List).await?)
}

#[tauri::command]
pub async fn get_workflow_revision(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
    revision: u32,
) -> CommandResult<RevisionWithWorkflow> {
    revision_answer(
        ask(
            &state,
            profile_id,
            workflow_id,
            RevisionOp::Get { revision },
        )
        .await?,
    )
}

/// Keeps `workflow` as its draft; nothing that runs changes.
#[tauri::command]
pub async fn save_workflow_draft(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow: Workflow,
) -> CommandResult<Vec<WorkflowRevisionInfo>> {
    let id = workflow.id;
    let op = RevisionOp::SaveDraft {
        workflow: Box::new(workflow),
    };
    revisions_answer(ask(&state, profile_id, id, op).await?)
}

/// Publishes the draft as the next revision.
#[tauri::command]
pub async fn publish_workflow_draft(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
    note: Option<String>,
) -> CommandResult<Vec<WorkflowRevisionInfo>> {
    revisions_answer(
        ask(
            &state,
            profile_id,
            workflow_id,
            RevisionOp::Publish { note },
        )
        .await?,
    )
}

#[tauri::command]
pub async fn discard_workflow_draft(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
) -> CommandResult<Vec<WorkflowRevisionInfo>> {
    revisions_answer(ask(&state, profile_id, workflow_id, RevisionOp::Discard).await?)
}

/// Publishes a copy of `revision` as the next revision.
#[tauri::command]
pub async fn restore_workflow_revision(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
    revision: u32,
) -> CommandResult<Vec<WorkflowRevisionInfo>> {
    let op = RevisionOp::Restore { revision };
    revisions_answer(ask(&state, profile_id, workflow_id, op).await?)
}

/// Turns a workflow on or off at once (no new revision). The only writer
/// of a workflow's on/off state.
#[tauri::command]
pub async fn set_workflow_enabled(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
    enabled: bool,
) -> CommandResult<Vec<WorkflowRevisionInfo>> {
    let op = RevisionOp::SetEnabled { enabled };
    match enabled_answer(ask(&state, profile_id, workflow_id, op).await?)? {
        Some(revisions) => Ok(revisions),
        None => revisions_answer(ask(&state, profile_id, workflow_id, RevisionOp::List).await?),
    }
}

#[cfg(test)]
mod revision_tests {
    use deckpilot_core::graph::{GRAPH_VERSION, WorkflowGraph};
    use deckpilot_ipc::workflows::RevisionState;

    use super::*;

    fn info(revision: u32, state: RevisionState) -> WorkflowRevisionInfo {
        serde_json::from_value(serde_json::json!({
            "revision": revision,
            "state": state,
            "definitionVersion": "v",
            "createdAt": 1,
        }))
        .unwrap()
    }

    /// A graph of only its trigger, marked format 2.
    fn claimed_version_2() -> WorkflowGraph {
        serde_json::from_value(serde_json::json!({
            "version": GRAPH_VERSION,
            "nodes": [{"id": "start", "type": "trigger", "position": {"x": 0.0, "y": 0.0}}],
            "edges": [],
        }))
        .unwrap()
    }

    fn json(request: Request) -> serde_json::Value {
        serde_json::to_value(request).unwrap()
    }

    fn code(error: &CommandError) -> String {
        serde_json::to_value(error).unwrap()["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    #[test]
    fn each_command_sends_its_protocol_26_request_for_the_workflow() {
        let id = WorkflowId::new();
        let w = id.to_string();
        let cases = [
            (
                RevisionOp::List,
                serde_json::json!({"type": "listWorkflowRevisions", "workflow": w}),
            ),
            (
                RevisionOp::Get { revision: 0 },
                serde_json::json!({"type": "getWorkflowRevision", "workflow": w, "revision": 0}),
            ),
            (
                RevisionOp::Publish {
                    note: Some("Planning".into()),
                },
                serde_json::json!({"type": "publishWorkflowDraft", "workflow": w, "note": "Planning"}),
            ),
            (
                RevisionOp::Publish { note: None },
                serde_json::json!({"type": "publishWorkflowDraft", "workflow": w}),
            ),
            (
                RevisionOp::Discard,
                serde_json::json!({"type": "discardWorkflowDraft", "workflow": w}),
            ),
            (
                RevisionOp::Restore { revision: 1 },
                serde_json::json!({"type": "restoreWorkflowRevision", "workflow": w, "revision": 1}),
            ),
            (
                RevisionOp::SetEnabled { enabled: false },
                serde_json::json!({"type": "setWorkflowEnabled", "workflow": w, "enabled": false}),
            ),
        ];
        for (op, expected) in cases {
            assert_eq!(json(op.request(id)), expected);
        }
    }

    #[test]
    fn a_draft_is_sent_whole_with_its_graph_in_the_oldest_format_that_holds_it() {
        let mut workflow = Workflow::new("After Meeting");
        // The window claimed format 2 for a graph with nothing of it.
        workflow.graph = Some(claimed_version_2());
        let id = workflow.id;
        let request = RevisionOp::SaveDraft {
            workflow: Box::new(workflow),
        }
        .request(id);
        let Request::SaveWorkflowDraft { workflow, note } = request else {
            panic!("not a draft request: {request:?}");
        };
        assert_eq!(workflow.id, id);
        assert_eq!(note, None);
        assert_eq!(workflow.graph.unwrap().version, 1);
    }

    #[test]
    fn answers_read_as_revisions_or_a_revision() {
        let list = vec![
            info(0, RevisionState::Draft),
            info(2, RevisionState::Published),
        ];
        assert_eq!(
            revisions_answer(Ok(Response::WorkflowRevisions {
                revisions: list.clone()
            }))
            .unwrap(),
            list
        );
        let workflow = Workflow::new("Meeting");
        let one = revision_answer(Ok(Response::WorkflowRevision {
            info: info(1, RevisionState::Published),
            workflow: Box::new(workflow.clone()),
        }))
        .unwrap();
        assert_eq!(one.workflow, workflow);
        assert_eq!(one.info.revision, 1);
        // Anything else is an unexpected answer, never taken for a list.
        assert!(revisions_answer(Ok(Response::Ok)).is_err());
        assert!(revision_answer(Ok(Response::Ok)).is_err());
    }

    #[test]
    fn turning_a_workflow_on_or_off_accepts_the_agents_plain_ok() {
        // The agent answers `setWorkflowEnabled` with `{"type": "ok"}`: a
        // change made, not a failure; the revisions are then read again.
        let ok: Response = serde_json::from_value(serde_json::json!({"type": "ok"})).unwrap();
        assert!(enabled_answer(Ok(ok)).unwrap().is_none());
        let list = vec![info(1, RevisionState::Published)];
        assert_eq!(
            enabled_answer(Ok(Response::WorkflowRevisions {
                revisions: list.clone()
            }))
            .unwrap(),
            Some(list)
        );
        let refused = enabled_answer(Err(ClientError::NotRunning)).unwrap_err();
        assert_eq!(code(&refused), "invalid.workflowRevisionsAgentNotRunning");
        assert!(
            enabled_answer(Ok(Response::RunTranscript {
                entries: Vec::new()
            }))
            .is_err()
        );
    }

    #[test]
    fn without_the_agent_every_command_says_to_start_it() {
        let list = revisions_answer(Err(ClientError::NotRunning)).unwrap_err();
        let one = revision_answer(Err(ClientError::NotRunning)).unwrap_err();
        assert_eq!(code(&list), "invalid.workflowRevisionsAgentNotRunning");
        assert_eq!(code(&one), "invalid.workflowRevisionsAgentNotRunning");
    }

    #[test]
    fn only_the_active_profile_has_revisions() {
        let active = ProfileId::new();
        assert!(active_matches(Some(active), active).is_ok());
        let other = active_matches(Some(ProfileId::new()), active).unwrap_err();
        assert_eq!(code(&other), "invalid.profileNotActive");
        assert!(active_matches(None, active).is_err());
    }

    #[test]
    fn saving_writes_the_graph_in_the_oldest_format_that_holds_it() {
        let mut workflow = Workflow::new("Deploy");
        workflow.graph = Some(claimed_version_2());
        normalize(&mut workflow);
        assert_eq!(workflow.graph.as_ref().unwrap().version, 1);
    }
}

// --- Workflow files (protocol 26, `deckpilot.workflow` format 1). The agent
// writes and reads the file's JSON (never a program, its arguments or a
// secret); the desktop only moves it between the chosen file and the
// agent, at most `MAX_WORKFLOW_FILE_BYTES`.

fn workflow_file_invalid(reason: &str) -> CommandError {
    CommandError::invalid("workflowFileInvalid", reason)
}

/// The file's JSON as the agent answered `exportWorkflowFile`.
fn file_answer(answer: Result<Response, ClientError>) -> CommandResult<serde_json::Value> {
    match answer {
        Ok(Response::WorkflowFile { file }) => Ok(file),
        Ok(other) => Err(super::agent::unexpected(&other)),
        Err(ClientError::NotRunning) => Err(agent_not_running()),
        Err(error) => Err(error.into()),
    }
}

/// What the agent kept of an imported file.
fn import_answer(answer: Result<Response, ClientError>) -> CommandResult<WorkflowFileImport> {
    match answer {
        Ok(Response::WorkflowImported { import }) => Ok(*import),
        Ok(other) => Err(super::agent::unexpected(&other)),
        Err(ClientError::NotRunning) => Err(agent_not_running()),
        Err(error) => Err(error.into()),
    }
}

/// The file's bytes as written: indented JSON with a final line break.
fn file_bytes(file: &serde_json::Value) -> CommandResult<Vec<u8>> {
    let mut bytes =
        serde_json::to_vec_pretty(file).map_err(|e| CommandError::Invalid(e.to_string()))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// A chosen file's JSON, refused when it is too large or not JSON (the
/// agent checks the rest: kind, format, contents).
fn read_workflow_file(bytes: &[u8]) -> CommandResult<serde_json::Value> {
    if bytes.len() > MAX_WORKFLOW_FILE_BYTES {
        return Err(workflow_file_invalid("the workflow file is too large"));
    }
    serde_json::from_slice(bytes).map_err(|_| workflow_file_invalid("not a workflow file"))
}

/// The bytes of the chosen file: a regular file only (never a FIFO, a
/// device or a folder, which could block or never end), read up to one
/// byte past the limit whatever its size claims, so a file that grows or
/// lies about its size is refused rather than read whole.
fn read_chosen_file(path: &std::path::Path) -> CommandResult<Vec<u8>> {
    use std::io::Read as _;
    let regular = |metadata: std::io::Result<std::fs::Metadata>| -> CommandResult<()> {
        let metadata = metadata.map_err(|e| CommandError::Invalid(e.to_string()))?;
        if metadata.is_file() {
            Ok(())
        } else {
            Err(workflow_file_invalid("not a workflow file"))
        }
    };
    // Before opening (opening a FIFO waits for a writer), and again on the
    // opened file (the path may have been swapped in between).
    regular(std::fs::metadata(path))?;
    let file = std::fs::File::open(path).map_err(|e| CommandError::Invalid(e.to_string()))?;
    regular(file.metadata())?;
    let mut bytes = Vec::new();
    file.take(MAX_WORKFLOW_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CommandError::Invalid(e.to_string()))?;
    if bytes.len() > MAX_WORKFLOW_FILE_BYTES {
        return Err(workflow_file_invalid("the workflow file is too large"));
    }
    Ok(bytes)
}

/// Writes the workflow (the head, or `revision`; 0 is the draft) to `path`
/// as a workflow file.
#[tauri::command]
pub async fn export_workflow_file(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    workflow_id: WorkflowId,
    revision: Option<u32>,
    path: String,
) -> CommandResult<()> {
    let op = RevisionOp::Export { revision };
    let file = file_answer(ask(&state, profile_id, workflow_id, op).await?)?;
    super::portability::write_export(std::path::Path::new(&path), &file_bytes(&file)?)
        .map_err(|e| CommandError::Invalid(e.to_string()))
}

/// Reads the workflow file at `path` into a draft (revision 0, never
/// published, triggers paused): of the workflow `replace`, or of a new one.
#[tauri::command]
pub async fn import_workflow_file(
    state: State<'_, AppState>,
    profile_id: ProfileId,
    path: String,
    replace: Option<WorkflowId>,
) -> CommandResult<WorkflowFileImport> {
    require_active(&state, profile_id)?;
    let file = read_workflow_file(&read_chosen_file(std::path::Path::new(&path))?)?;
    import_answer(agent::request(&state.paths, Request::ImportWorkflowFile { file, replace }).await)
}

#[cfg(test)]
mod file_tests {
    use super::*;

    fn code(error: &CommandError) -> String {
        serde_json::to_value(error).unwrap()["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn file() -> serde_json::Value {
        serde_json::json!({
            "format": 1,
            "kind": "deckpilot.workflow",
            "exportedBy": "0.18.0",
            "workflow": {"name": "After Meeting"},
            "requires": {"graphVersion": 2, "commandsToSet": ["w/list_tasks"]},
        })
    }

    #[test]
    fn export_asks_for_the_head_or_a_revision() {
        let id = WorkflowId::new();
        let w = id.to_string();
        assert_eq!(
            serde_json::to_value(RevisionOp::Export { revision: None }.request(id)).unwrap(),
            serde_json::json!({"type": "exportWorkflowFile", "workflow": w})
        );
        assert_eq!(
            serde_json::to_value(RevisionOp::Export { revision: Some(0) }.request(id)).unwrap(),
            serde_json::json!({"type": "exportWorkflowFile", "workflow": w, "revision": 0})
        );
    }

    #[test]
    fn import_sends_the_file_as_a_new_workflow_or_a_draft_of_one() {
        let id = WorkflowId::new();
        assert_eq!(
            serde_json::to_value(Request::ImportWorkflowFile {
                file: file(),
                replace: None
            })
            .unwrap(),
            serde_json::json!({"type": "importWorkflowFile", "file": file()})
        );
        assert_eq!(
            serde_json::to_value(Request::ImportWorkflowFile {
                file: file(),
                replace: Some(id)
            })
            .unwrap()["replace"],
            serde_json::json!(id.to_string())
        );
    }

    #[test]
    fn answers_read_as_the_file_or_what_the_import_kept() {
        let answer: Response =
            serde_json::from_value(serde_json::json!({"type": "workflowFile", "file": file()}))
                .unwrap();
        assert_eq!(file_answer(Ok(answer)).unwrap(), file());
        let id = WorkflowId::new();
        let answer: Response = serde_json::from_value(serde_json::json!({
            "type": "workflowImported",
            "import": {
                "workflow": id.to_string(),
                "revision": 0,
                "existing": false,
                "missingActions": ["http.request"],
                "missingProjectVariables": ["jira_base_url"],
                "commandsToSet": [format!("{id}/list_tasks")],
            },
        }))
        .unwrap();
        let kept = import_answer(Ok(answer)).unwrap();
        assert_eq!(kept.workflow, id);
        assert_eq!(kept.revision, 0);
        assert!(!kept.existing);
        assert_eq!(kept.missing_actions, ["http.request"]);
        assert_eq!(kept.missing_project_variables, ["jira_base_url"]);
        assert_eq!(kept.commands_to_set, [format!("{id}/list_tasks")]);
        // What the window receives: camelCase, empty lists left out.
        let sent = serde_json::to_value(&kept).unwrap();
        assert_eq!(sent["commandsToSet"][0], format!("{id}/list_tasks"));
        assert!(sent.get("subWorkflows").is_none());
        assert!(file_answer(Ok(Response::Ok)).is_err());
        assert!(import_answer(Ok(Response::Ok)).is_err());
        assert_eq!(
            code(&import_answer(Err(ClientError::NotRunning)).unwrap_err()),
            "invalid.workflowRevisionsAgentNotRunning"
        );
    }

    #[test]
    fn a_chosen_file_is_read_whole_only_when_regular_and_small_enough() {
        let dir = tempfile::tempdir().unwrap();
        let fine = dir.path().join("after-meeting.deckpilot-workflow.json");
        std::fs::write(&fine, file_bytes(&file()).unwrap()).unwrap();
        assert_eq!(
            read_workflow_file(&read_chosen_file(&fine).unwrap()).unwrap(),
            file()
        );
        // Exactly the limit is read; one byte more is refused.
        let at_limit = dir.path().join("at-limit.json");
        std::fs::write(&at_limit, vec![b' '; MAX_WORKFLOW_FILE_BYTES]).unwrap();
        assert_eq!(
            read_chosen_file(&at_limit).unwrap().len(),
            MAX_WORKFLOW_FILE_BYTES
        );
        let oversized = dir.path().join("oversized.json");
        std::fs::write(&oversized, vec![b' '; MAX_WORKFLOW_FILE_BYTES + 1]).unwrap();
        assert_eq!(
            code(&read_chosen_file(&oversized).unwrap_err()),
            "invalid.workflowFileInvalid"
        );
        // A folder is not a file.
        assert_eq!(
            code(&read_chosen_file(dir.path()).unwrap_err()),
            "invalid.workflowFileInvalid"
        );
    }

    /// A FIFO would block the read until something writes to it: refused
    /// before reading.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_reading_it() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("workflow.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        // No writer: opening it would wait forever. Refused at once.
        let refused = read_chosen_file(&fifo).unwrap_err();
        assert_eq!(code(&refused), "invalid.workflowFileInvalid");
        // A device is refused the same way.
        assert_eq!(
            code(&read_chosen_file(std::path::Path::new("/dev/zero")).unwrap_err()),
            "invalid.workflowFileInvalid"
        );
    }

    #[test]
    fn a_chosen_file_must_be_json_and_small_enough() {
        let bytes = file_bytes(&file()).unwrap();
        assert!(bytes.ends_with(b"}\n"));
        assert_eq!(read_workflow_file(&bytes).unwrap(), file());
        assert_eq!(
            code(&read_workflow_file(b"<html>").unwrap_err()),
            "invalid.workflowFileInvalid"
        );
        let large = vec![b' '; MAX_WORKFLOW_FILE_BYTES + 1];
        assert_eq!(
            code(&read_workflow_file(&large).unwrap_err()),
            "invalid.workflowFileInvalid"
        );
    }
}
