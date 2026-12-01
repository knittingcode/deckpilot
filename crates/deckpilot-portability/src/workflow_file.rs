//! One workflow as a file (format 1, `kind: "deckpilot.workflow"`,
//! decision 9): what the editor exports to share a workflow and imports
//! again — as a **draft** of the workflow, never published, its triggers
//! paused.
//!
//! The file holds the workflow, the sub-workflows it calls (also imported
//! as drafts) and what it needs to run (`requires`: the graph format, the
//! action types of the actions it runs, the events it waits for or starts
//! on, the project variables it reads). Never in it: this computer's
//! command settings (the executable allow-list, *Allow running commands*),
//! a folder path typed into a Run Command node (left out), revisions,
//! paused runs, answers, credentials or values of variables. An import
//! checks the format and the size, and names what is missing here.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use deckpilot_core::graph::{Mapping, NodeKind};
use deckpilot_core::trigger::TriggerKind;
use deckpilot_core::{Profile, Workflow, WorkflowId};

use crate::PortabilityError;

/// Format of [`WorkflowFile`] this build reads and writes.
pub const WORKFLOW_FILE_FORMAT: u32 = 1;
/// [`WorkflowFile::kind`].
pub const WORKFLOW_FILE_KIND: &str = "deckpilot.workflow";
/// Largest file read.
pub const MAX_WORKFLOW_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Sub-workflows a file carries at most.
pub const MAX_SUB_WORKFLOWS: usize = 32;

/// What a workflow needs to run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requirements {
    /// The graph format (`deckpilot_core::graph::GRAPH_VERSION`).
    pub graph_version: u32,
    /// Action types of the actions its nodes run.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub actions: BTreeSet<String>,
    /// Events it starts on or waits for.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub event_sources: BTreeSet<String>,
    /// Keys of the project variables it reads (`projects.current.<key>`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub project_variables: BTreeSet<String>,
}

/// One workflow, shared as a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowFile {
    pub format: u32,
    pub kind: String,
    /// The DeckPilot version that wrote it.
    pub exported_by: String,
    pub workflow: Workflow,
    pub requires: Requirements,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_workflows: Vec<Workflow>,
}

/// A workflow file read for import: the drafts to keep and what the
/// profile lacks to run them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowImport {
    /// The workflow, then its sub-workflows: each to be kept as a draft,
    /// triggers paused.
    pub drafts: Vec<Workflow>,
    /// Action types the profile has no action of.
    pub missing_actions: Vec<String>,
    /// Project variables not defined in the profile.
    pub missing_project_variables: Vec<String>,
}

/// A path typed as is (no reference) that names a folder of this computer.
fn is_machine_path(mapping: &Mapping) -> bool {
    let Mapping::Template { template } = mapping else {
        return false;
    };
    let text = template.trim();
    !text.contains("{{")
        && (text.starts_with('/')
            || text.starts_with('~')
            || text.starts_with("\\\\")
            || text.as_bytes().get(1) == Some(&b':'))
}

/// `workflow` without what belongs to this computer: a Run Command
/// node's folder typed as a path.
fn portable(workflow: &Workflow) -> Workflow {
    let mut workflow = workflow.clone();
    if let Some(graph) = &mut workflow.graph {
        for node in &mut graph.nodes {
            if let NodeKind::Command(command) = &mut node.kind
                && command
                    .working_directory
                    .as_ref()
                    .is_some_and(is_machine_path)
            {
                command.working_directory = None;
            }
        }
    }
    workflow
}

/// The workflows `workflow` calls or loops over, transitively.
fn sub_workflows(profile: &Profile, workflow: &Workflow) -> Vec<Workflow> {
    let mut seen = BTreeSet::from([workflow.id]);
    let mut queue = vec![workflow.clone()];
    let mut found = Vec::new();
    while let Some(next) = queue.pop() {
        let Some(graph) = &next.graph else { continue };
        for node in &graph.nodes {
            let called = match &node.kind {
                NodeKind::Call { workflow, .. } | NodeKind::Loop { workflow, .. } => *workflow,
                _ => continue,
            };
            if seen.insert(called)
                && let Some(sub) = profile.workflow(called)
            {
                found.push(sub.clone());
                queue.push(sub.clone());
            }
        }
    }
    found.truncate(MAX_SUB_WORKFLOWS);
    found
}

/// What `workflows` need, with `profile`'s actions.
fn requirements(profile: &Profile, workflows: &[&Workflow]) -> Requirements {
    let mut requires = Requirements {
        graph_version: deckpilot_core::graph::GRAPH_VERSION_1,
        ..Requirements::default()
    };
    for workflow in workflows {
        for trigger in &workflow.triggers {
            if let TriggerKind::Event { source, .. } = &trigger.kind {
                requires.event_sources.insert(source.clone());
            }
        }
        if let Some(graph) = &workflow.graph {
            requires.graph_version = requires.graph_version.max(graph.required_version());
            for node in &graph.nodes {
                match &node.kind {
                    NodeKind::Action { action, .. } => {
                        if let Some(instance) = profile.action(*action) {
                            requires
                                .actions
                                .insert(instance.action_type.as_str().to_owned());
                        }
                    }
                    NodeKind::WaitEvent { source, .. } => {
                        requires.event_sources.insert(source.clone());
                    }
                    _ => {}
                }
            }
        }
        for step in &workflow.steps {
            if let Some(instance) = profile.action(step.action) {
                requires
                    .actions
                    .insert(instance.action_type.as_str().to_owned());
            }
        }
        let text = serde_json::to_string(workflow).unwrap_or_default();
        for (at, _) in text.match_indices("projects.current.") {
            let rest = &text[at..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(rest.len());
            let id = rest[..end].trim_end_matches('.');
            if let Some(key) = deckpilot_core::variables::project_variables::reference_key(id) {
                requires.project_variables.insert(key.to_owned());
            }
        }
    }
    requires
}

/// The file for `workflow` of `profile`, written by `app_version`.
pub fn export_workflow(
    profile: &Profile,
    workflow: WorkflowId,
    app_version: &str,
) -> Result<WorkflowFile, PortabilityError> {
    let definition = profile
        .workflow(workflow)
        .ok_or_else(|| PortabilityError::Invalid("no such workflow".into()))?;
    let subs = sub_workflows(profile, definition);
    let all: Vec<&Workflow> = std::iter::once(definition).chain(&subs).collect();
    let requires = requirements(profile, &all);
    Ok(WorkflowFile {
        format: WORKFLOW_FILE_FORMAT,
        kind: WORKFLOW_FILE_KIND.into(),
        exported_by: app_version.into(),
        workflow: portable(definition),
        requires,
        sub_workflows: subs.iter().map(portable).collect(),
    })
}

/// Reads a workflow file (untrusted): size, kind and format checked, the
/// workflows validated by their own rules when kept.
pub fn read_workflow_file(bytes: &[u8]) -> Result<WorkflowFile, PortabilityError> {
    if bytes.len() > MAX_WORKFLOW_FILE_BYTES {
        return Err(PortabilityError::TooLarge);
    }
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    if value.get("kind").and_then(|k| k.as_str()) != Some(WORKFLOW_FILE_KIND) {
        return Err(PortabilityError::NotAnArchive);
    }
    let format = value
        .get("format")
        .and_then(serde_json::Value::as_u64)
        .and_then(|f| u32::try_from(f).ok())
        .unwrap_or(0);
    if format == 0 || format > WORKFLOW_FILE_FORMAT {
        return Err(PortabilityError::UnsupportedVersion(format));
    }
    let file: WorkflowFile = serde_json::from_value(value)?;
    if file.sub_workflows.len() > MAX_SUB_WORKFLOWS {
        return Err(PortabilityError::Invalid("too many sub-workflows".into()));
    }
    if let Some(graph) = &file.workflow.graph
        && graph.version > deckpilot_core::graph::GRAPH_VERSION
    {
        return Err(PortabilityError::UnsupportedVersion(graph.version));
    }
    Ok(file)
}

/// What importing `file` into `profile` keeps: every workflow as a draft
/// with its triggers paused (never published, never started by a
/// trigger), and what the profile lacks.
pub fn import_workflow(file: WorkflowFile, profile: &Profile) -> WorkflowImport {
    let have: BTreeSet<String> = profile
        .actions
        .iter()
        .map(|a| a.action_type.as_str().to_owned())
        .collect();
    let defined: BTreeSet<String> = profile
        .project_variables
        .iter()
        .map(|d| d.key.as_str().to_owned())
        .collect();
    let drafts = std::iter::once(file.workflow)
        .chain(file.sub_workflows)
        .map(|mut workflow| {
            workflow.triggers_paused = true;
            workflow
        })
        .collect();
    WorkflowImport {
        drafts,
        missing_actions: file
            .requires
            .actions
            .into_iter()
            .filter(|a| !have.contains(a))
            .collect(),
        missing_project_variables: file
            .requires
            .project_variables
            .into_iter()
            .filter(|k| !defined.contains(k))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AFTER_MEETING: &str = include_str!("../../../docs/examples/after-meeting.workflow.json");

    fn profile() -> Profile {
        let mut profile = Profile::new("Work");
        let mut workflow: Workflow = serde_json::from_str(AFTER_MEETING).unwrap();
        workflow
            .triggers
            .push(deckpilot_core::trigger::WorkflowTrigger {
                kind: TriggerKind::Event {
                    source: "calls.meetingEnded".into(),
                    dedupe_minutes: None,
                },
                inputs: std::collections::BTreeMap::new(),
            });
        // A folder typed as a path of this computer.
        if let Some(graph) = &mut workflow.graph {
            for node in &mut graph.nodes {
                if let NodeKind::Command(command) = &mut node.kind {
                    command.working_directory = Some(Mapping::Template {
                        template: "/home/fixture/work".into(),
                    });
                }
            }
        }
        profile.workflows.push(workflow);
        profile
    }

    /// The file names what the workflow needs and nothing of this
    /// computer: no folder path, no allow-list, no command settings.
    #[test]
    fn workflow_file_never_names_a_program() {
        let profile = profile();
        let file = export_workflow(&profile, profile.workflows[0].id, "0.19.0").unwrap();
        let json = serde_json::to_string(&file).unwrap();
        for local in [
            "/home/fixture/work",
            "executableAllowList",
            "allowCommands",
            "/opt/",
        ] {
            assert!(!json.contains(local), "{local} is in the file");
        }
        assert_eq!(file.requires.graph_version, 2);
        assert_eq!(
            file.requires.project_variables,
            BTreeSet::from(["jira_base_url".to_owned()])
        );
        assert_eq!(
            file.requires.event_sources,
            BTreeSet::from(["calls.meetingEnded".to_owned()])
        );
        // Read back and imported: a draft whose triggers are paused.
        let read = read_workflow_file(json.as_bytes()).unwrap();
        let import = import_workflow(read, &Profile::new("Other"));
        assert_eq!(import.drafts.len(), 1);
        assert!(import.drafts[0].triggers_paused);
        assert_eq!(import.missing_project_variables, ["jira_base_url"]);
    }

    #[test]
    fn other_files_and_newer_formats_are_refused() {
        assert!(matches!(
            read_workflow_file(br#"{"kind": "deckpilot.layout", "format": 1}"#),
            Err(PortabilityError::NotAnArchive)
        ));
        assert!(matches!(
            read_workflow_file(br#"{"kind": "deckpilot.workflow", "format": 2}"#),
            Err(PortabilityError::UnsupportedVersion(2))
        ));
        let big = vec![b' '; MAX_WORKFLOW_FILE_BYTES + 1];
        assert!(matches!(
            read_workflow_file(&big),
            Err(PortabilityError::TooLarge)
        ));
    }
}
