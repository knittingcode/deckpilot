//! Interactive nodes: a Question, a Checklist and a Wait pause a run until
//! the user answers, ticks the items or the time has passed.
//!
//! A run that reaches an interactive node does not block a thread. The
//! executor resolves the node's texts (prompt, option and item labels may
//! contain `{{ … }}` placeholders; conditional checklist items are decided
//! now), records an [`Interaction`] and, once nothing else can run,
//! **suspends**: the run ends with [`super::RunStatus::Waiting`] and a
//! [`RunSnapshot`] of everything it resolved so far. The caller (the agent)
//! stores the snapshot together with the workflow definition the run
//! started with, and resumes the run from it when an [`Answer`] arrives —
//! after the window closed, the agent restarted or the computer rebooted.
//!
//! What a node does with an answer is decided here ([`Interaction::accept`]),
//! so validation is the same for every client:
//!
//! | Node | Answer | Outputs | Ports |
//! |---|---|---|---|
//! | Question, yes/no | `yesNo` | `answer` (`true`/`false`) | `true`, `false` |
//! | Question, confirmation | `confirm` | `answer` (`true`) | `out` |
//! | Question, one choice | `choice` (one key) | `answer` (key), `label` | `option<n>` when it branches, else `out` |
//! | Question, several choices | `choice` (keys) | `answer` (keys, `,`-separated), `count`, per option `true`/`false` | `out` |
//! | Question, text | `text` | `answer` | `out` |
//! | Question, number | `number` | `answer` (whole number) | `out` |
//! | Checklist | `checklist` (checked keys) | per shown item `true`/`false`, `checked`, `total` | `out` |
//! | Wait | `continue` | — | `out` |
//!
//! A checklist only records what the user ticked. Ticking an item never
//! does anything outside the run — it does not complete a task in another
//! system — unless the workflow explicitly connects an action that reads
//! the item's output.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{NodeId, NodeKind, OutputSpec, Port, Predicate, ValueKind};

/// Options a choice question offers, at most.
pub const MAX_OPTIONS: usize = 16;
/// Items a checklist has, at most.
pub const MAX_CHECKLIST_ITEMS: usize = 32;
/// Characters of a text answer, at most.
pub const MAX_TEXT_ANSWER: usize = 2000;
/// Characters of a prompt, title or label, at most.
pub const MAX_PROMPT: usize = 500;
/// Longest Wait: seven days.
pub const MAX_WAIT_MINUTES: u32 = 7 * 24 * 60;

/// Output keys a question always uses; option keys may not take them.
pub const RESERVED_OUTPUTS: [&str; 4] = ["answer", "count", "label", "total"];

/// An option of a choice question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceOption {
    /// What the answer holds, e.g. `project_a`. 1–64 letters, digits, `_`.
    pub key: String,
    /// What the user sees; may contain `{{ … }}` placeholders.
    pub label: String,
}

/// What a question asks for, and how the answer is checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AnswerSpec {
    /// Yes or no; continues through `true` or `false`.
    YesNo,
    /// One button to confirm; continues through `out`.
    Confirm,
    /// One or several of the options.
    #[serde(rename_all = "camelCase")]
    Choice {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<ChoiceOption>,
        /// The options are the profile's projects (key, name), read when
        /// the question is asked; `options`, if any, are used instead when
        /// the profile has no projects.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        from_projects: bool,
        /// Several options may be chosen.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        multiple: bool,
        /// Several choices: at least this many (default 1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<u32>,
        /// Several choices: at most this many.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
        /// One choice: every option has its own output port
        /// (`option0`, `option1`, …) instead of `out`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        branch: bool,
    },
    /// Free text.
    #[serde(rename_all = "camelCase")]
    Text {
        /// At least this many characters (after trimming); 0 accepts an
        /// empty answer.
        #[serde(default)]
        min_length: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        multiline: bool,
        /// The answer may be secret: later nodes can use it, history and
        /// events never show it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sensitive: bool,
    },
    /// A whole number.
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
    },
}

/// An item of a checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistItem {
    /// Output key of the item. 1–64 letters, digits, `_`.
    pub key: String,
    /// What the user sees; may contain `{{ … }}` placeholders (a dynamic
    /// label, resolved when the checklist is shown).
    pub label: String,
    /// An optional item does not count for [`Completion::AllRequired`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// The item is shown only when this holds when the checklist is
    /// reached (a conditional item).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<Predicate>,
}

/// When a checklist is complete.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Completion {
    /// Every shown item that is not optional is ticked.
    #[default]
    AllRequired,
    /// Every shown item is ticked.
    All,
    /// At least `count` shown items are ticked.
    AtLeast { count: u32 },
}

fn default_true() -> bool {
    true
}

/// The interactive node kinds' configuration, kept out of [`NodeKind`] so
/// the graph model stays readable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// What is asked; may contain `{{ … }}` placeholders.
    pub prompt: String,
    /// More detail shown under the prompt.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub answer: AnswerSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checklist {
    /// Shown above the items; may contain `{{ … }}` placeholders.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub items: Vec<ChecklistItem>,
    #[serde(default)]
    pub completion: Completion,
    /// Continue as soon as the checklist is complete. Otherwise the user
    /// continues explicitly (allowed once it is complete).
    #[serde(default = "default_true")]
    pub auto_continue: bool,
}

/// The ports a question offers.
pub(crate) fn question_ports(question: &Question) -> Vec<Port> {
    match &question.answer {
        AnswerSpec::YesNo => vec![Port::True, Port::False],
        AnswerSpec::Choice {
            options,
            branch: true,
            multiple: false,
            from_projects: false,
            ..
        } => (0..options.len().min(MAX_OPTIONS))
            .filter_map(|i| u8::try_from(i).ok().map(Port::Option))
            .collect(),
        _ => vec![Port::Out],
    }
}

/// The outputs a question or checklist provides, for validation and the
/// editor's output pickers.
pub fn interactive_outputs(kind: &NodeKind) -> Vec<OutputSpec> {
    match kind {
        NodeKind::Question(question) => match &question.answer {
            AnswerSpec::YesNo | AnswerSpec::Confirm => {
                vec![OutputSpec::new("answer", "Answer", ValueKind::Boolean)]
            }
            AnswerSpec::Choice {
                options,
                from_projects,
                multiple,
                ..
            } => {
                if *multiple {
                    let mut outputs = vec![
                        OutputSpec::new("answer", "Chosen options", ValueKind::Text),
                        OutputSpec::new("count", "Number chosen", ValueKind::Integer),
                    ];
                    outputs.extend(
                        options
                            .iter()
                            .map(|o| OutputSpec::new(&o.key, &o.label, ValueKind::Boolean)),
                    );
                    outputs
                } else {
                    let kind = if *from_projects && options.is_empty() {
                        ValueKind::ProjectKey
                    } else {
                        ValueKind::Text
                    };
                    vec![
                        OutputSpec::new("answer", "Answer", kind),
                        OutputSpec::new("label", "Answer label", ValueKind::Text),
                    ]
                }
            }
            AnswerSpec::Text { sensitive, .. } => {
                let output = OutputSpec::new("answer", "Answer", ValueKind::Text);
                vec![if *sensitive {
                    output.sensitive()
                } else {
                    output
                }]
            }
            AnswerSpec::Number { .. } => {
                vec![OutputSpec::new("answer", "Answer", ValueKind::Integer)]
            }
        },
        NodeKind::Checklist(checklist) => {
            let mut outputs = vec![
                OutputSpec::new("checked", "Items ticked", ValueKind::Integer),
                OutputSpec::new("total", "Items shown", ValueKind::Integer),
            ];
            outputs.extend(checklist.items.iter().map(|item| {
                let output = OutputSpec::new(&item.key, &item.label, ValueKind::Boolean);
                // A conditional item may not be shown, and has no output then.
                if item.condition.is_some() {
                    output.optional()
                } else {
                    output
                }
            }));
            outputs
        }
        _ => Vec::new(),
    }
}

/// A checklist item as shown in a waiting run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingItem {
    pub key: String,
    /// The resolved label.
    pub label: String,
    pub required: bool,
    /// Ticked so far; kept while the run waits.
    #[serde(default)]
    pub checked: bool,
}

/// What a waiting node asks of the user, with its texts resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum InteractionKind {
    #[serde(rename_all = "camelCase")]
    Question {
        prompt: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        description: String,
        /// With resolved option labels; for project questions, the
        /// profile's projects at the time it was asked.
        answer: AnswerSpec,
    },
    #[serde(rename_all = "camelCase")]
    Checklist {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        /// Only the items shown (conditions held).
        items: Vec<PendingItem>,
        completion: Completion,
        auto_continue: bool,
    },
    #[serde(rename_all = "camelCase")]
    Wait {
        minutes: u32,
        /// When the wait is over, in milliseconds since the Unix epoch;
        /// set by the caller when the run suspends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at: Option<u64>,
    },
}

/// A node a run waits at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Interaction {
    pub node: NodeId,
    /// The node's label, when it has one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(flatten)]
    pub kind: InteractionKind,
}

/// The user's answer to an [`Interaction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Answer {
    YesNo {
        value: bool,
    },
    Confirm,
    Choice {
        selected: Vec<String>,
    },
    Text {
        value: String,
    },
    Number {
        value: i64,
    },
    /// The keys of the ticked items; completes the checklist.
    Checklist {
        checked: Vec<String>,
    },
    /// A Wait is over.
    Continue,
}

/// What an accepted answer does: the node's outputs and the port it takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub outputs: BTreeMap<String, String>,
    pub port: Port,
    /// What the node reports, without the answer itself.
    pub message: String,
}

impl Interaction {
    /// Ticks or clears a checklist item; `Err` when there is no such item
    /// or this is not a checklist.
    pub fn set_checked(&mut self, key: &str, checked: bool) -> Result<(), String> {
        let InteractionKind::Checklist { items, .. } = &mut self.kind else {
            return Err("this is not a checklist".into());
        };
        let item = items
            .iter_mut()
            .find(|item| item.key == key)
            .ok_or_else(|| format!("the checklist has no item `{key}`"))?;
        item.checked = checked;
        Ok(())
    }

    /// The answer that completes the checklist with what is ticked now,
    /// when that completes it.
    pub fn checklist_answer(&self) -> Option<Answer> {
        let InteractionKind::Checklist {
            items, completion, ..
        } = &self.kind
        else {
            return None;
        };
        let checked: Vec<String> = items
            .iter()
            .filter(|item| item.checked)
            .map(|item| item.key.clone())
            .collect();
        complete(items, *completion, &checked).then_some(Answer::Checklist { checked })
    }

    /// Whether the checklist continues by itself once complete.
    pub fn auto_continues(&self) -> bool {
        matches!(
            self.kind,
            InteractionKind::Checklist {
                auto_continue: true,
                ..
            }
        )
    }

    /// Checks `answer` and works out the node's outputs and port. Messages
    /// say what is wrong without repeating the answer.
    #[allow(clippy::too_many_lines)] // One arm per kind of node or answer.
    pub fn accept(&self, answer: &Answer) -> Result<Accepted, String> {
        let accepted = |outputs: BTreeMap<String, String>, port, message: &str| Accepted {
            outputs,
            port,
            message: message.to_owned(),
        };
        let single = |key: &str, value: String| BTreeMap::from([(key.to_owned(), value)]);
        match (&self.kind, answer) {
            (InteractionKind::Question { answer: spec, .. }, answer) => match (spec, answer) {
                (AnswerSpec::YesNo, Answer::YesNo { value }) => Ok(accepted(
                    single("answer", value.to_string()),
                    if *value { Port::True } else { Port::False },
                    if *value {
                        "answered yes"
                    } else {
                        "answered no"
                    },
                )),
                (AnswerSpec::Confirm, Answer::Confirm) => Ok(accepted(
                    single("answer", "true".into()),
                    Port::Out,
                    "confirmed",
                )),
                (
                    AnswerSpec::Choice {
                        options,
                        multiple,
                        min,
                        max,
                        branch,
                        ..
                    },
                    Answer::Choice { selected },
                ) => accept_choice(options, *multiple, (*min, *max), *branch, selected),
                (
                    AnswerSpec::Text {
                        min_length,
                        max_length,
                        ..
                    },
                    Answer::Text { value },
                ) => {
                    let length = value.trim().chars().count();
                    let max = max_length.map_or(MAX_TEXT_ANSWER, |m| {
                        usize::try_from(m).unwrap_or(MAX_TEXT_ANSWER)
                    });
                    if length < usize::try_from(*min_length).unwrap_or(usize::MAX) {
                        return Err(if *min_length <= 1 {
                            "an answer is required".to_owned()
                        } else {
                            format!("the answer needs at least {min_length} characters")
                        });
                    }
                    if value.chars().count() > max.min(MAX_TEXT_ANSWER) {
                        return Err(format!(
                            "the answer may have at most {} characters",
                            max.min(MAX_TEXT_ANSWER)
                        ));
                    }
                    Ok(accepted(
                        single("answer", value.clone()),
                        Port::Out,
                        "answered",
                    ))
                }
                (AnswerSpec::Number { min, max }, Answer::Number { value }) => {
                    if min.is_some_and(|min| *value < min) {
                        return Err(format!("the number must be at least {}", min.unwrap_or(0)));
                    }
                    if max.is_some_and(|max| *value > max) {
                        return Err(format!("the number must be at most {}", max.unwrap_or(0)));
                    }
                    Ok(accepted(
                        single("answer", value.to_string()),
                        Port::Out,
                        "answered",
                    ))
                }
                _ => Err("this answer does not fit the question".into()),
            },
            (
                InteractionKind::Checklist {
                    items, completion, ..
                },
                Answer::Checklist { checked },
            ) => {
                if let Some(unknown) = checked
                    .iter()
                    .find(|key| !items.iter().any(|item| &item.key == *key))
                {
                    return Err(format!("the checklist has no item `{unknown}`"));
                }
                if !complete(items, *completion, checked) {
                    return Err(match completion {
                        Completion::AllRequired => "tick every required item first".to_owned(),
                        Completion::All => "tick every item first".to_owned(),
                        Completion::AtLeast { count } => {
                            format!("tick at least {count} items first")
                        }
                    });
                }
                let mut outputs: BTreeMap<String, String> = items
                    .iter()
                    .map(|item| (item.key.clone(), checked.contains(&item.key).to_string()))
                    .collect();
                let ticked = items.iter().filter(|i| checked.contains(&i.key)).count();
                outputs.insert("checked".into(), ticked.to_string());
                outputs.insert("total".into(), items.len().to_string());
                Ok(accepted(
                    outputs,
                    Port::Out,
                    &format!("{ticked} of {} items done", items.len()),
                ))
            }
            (InteractionKind::Wait { .. }, Answer::Continue) => {
                Ok(accepted(BTreeMap::new(), Port::Out, "waited"))
            }
            _ => Err("this answer does not fit what the workflow waits for".into()),
        }
    }
}

fn complete(items: &[PendingItem], completion: Completion, checked: &[String]) -> bool {
    let ticked = |item: &PendingItem| checked.contains(&item.key);
    match completion {
        Completion::AllRequired => items.iter().filter(|i| i.required).all(ticked),
        Completion::All => items.iter().all(ticked),
        Completion::AtLeast { count } => {
            items.iter().filter(|i| ticked(i)).count() >= usize::try_from(count).unwrap_or(0)
        }
    }
}

fn accept_choice(
    options: &[ChoiceOption],
    multiple: bool,
    (min, max): (Option<u32>, Option<u32>),
    branch: bool,
    selected: &[String],
) -> Result<Accepted, String> {
    let unique: BTreeSet<&String> = selected.iter().collect();
    if unique.len() != selected.len() {
        return Err("an option is chosen twice".into());
    }
    if selected
        .iter()
        .any(|key| !options.iter().any(|o| &o.key == key))
    {
        return Err("that is not one of the options".into());
    }
    if !multiple {
        let [key] = selected else {
            return Err("choose exactly one option".into());
        };
        let index = options.iter().position(|o| &o.key == key).unwrap_or(0);
        let port = if branch {
            u8::try_from(index).map_or(Port::Out, Port::Option)
        } else {
            Port::Out
        };
        let label = options
            .get(index)
            .map(|o| o.label.clone())
            .unwrap_or_default();
        return Ok(Accepted {
            outputs: BTreeMap::from([("answer".to_owned(), key.clone()), ("label".into(), label)]),
            port,
            message: "chose an option".into(),
        });
    }
    let count = u32::try_from(selected.len()).unwrap_or(u32::MAX);
    let min = min.unwrap_or(1);
    if count < min {
        return Err(if min == 1 {
            "choose at least one option".to_owned()
        } else {
            format!("choose at least {min} options")
        });
    }
    if max.is_some_and(|max| count > max) {
        return Err(format!("choose at most {} options", max.unwrap_or(0)));
    }
    // In the order of the options, not of the clicks.
    let chosen: Vec<&str> = options
        .iter()
        .filter(|o| selected.contains(&o.key))
        .map(|o| o.key.as_str())
        .collect();
    let mut outputs: BTreeMap<String, String> = options
        .iter()
        .map(|o| (o.key.clone(), selected.contains(&o.key).to_string()))
        .collect();
    outputs.insert("answer".into(), chosen.join(","));
    outputs.insert("count".into(), count.to_string());
    Ok(Accepted {
        outputs,
        port: Port::Out,
        message: format!("chose {count} options"),
    })
}

/// A run paused at interactive nodes: everything it resolved, so it can
/// continue later — after the agent restarted — exactly where it stopped.
/// Stored by the caller with the workflow definition the run started
/// with; it is runtime state, never exported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSnapshot {
    /// Format of the snapshot; a newer one is not resumed.
    pub version: u32,
    /// Time the run was active before it paused, in milliseconds.
    pub elapsed_ms: u64,
    pub(crate) initial: crate::ActiveProjectContext,
    pub(crate) taken: BTreeMap<NodeId, BTreeSet<Port>>,
    pub(crate) contexts: BTreeMap<NodeId, super::executor::Carried>,
    pub(crate) variables: BTreeMap<NodeId, super::executor::Variables>,
    pub(crate) initial_variables: super::executor::Variables,
    pub(crate) outputs: super::mapping::Outputs,
    pub(crate) reports: Vec<super::NodeReport>,
    /// The nodes it waits at.
    pub waiting: BTreeMap<NodeId, Interaction>,
    /// The project data the run started with (version 2): its project
    /// variables and repositories, so it continues with them after a
    /// restart, whatever changed meanwhile. `None` in a snapshot of
    /// version 1: such a run continues with today's values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured: Option<CapturedContext>,
}

/// Current [`RunSnapshot::version`]: 2 adds [`RunSnapshot::captured`]. A
/// snapshot of version 1 still resumes.
pub const SNAPSHOT_VERSION: u32 = 2;

/// What a run captured when it started (decision OD-5): the project
/// variables' definitions and, for every project of its profile, the
/// project's own values, its repositories (with their remotes) and the
/// folders they are bound to on this computer. The effective value of
/// every project variable is a function of these alone, so a run that
/// continues with them resolves exactly what it resolved before it
/// paused. A `secretRef` value is a credential's name, never the secret.
/// Runtime state: stored with the paused run, never exported or shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedContext {
    /// Format of the capture; a newer one is not applied.
    pub format: u32,
    /// When it was captured, milliseconds since the Unix epoch.
    pub captured_at_ms: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub definitions: Vec<crate::variables::project_variables::ProjectVariableDefinition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<crate::ProjectId, CapturedProject>,
}

/// One project in a [`CapturedContext`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedProject {
    /// The project's own values of project variables.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<
        crate::variables::project_variables::ProjectVariableKey,
        crate::variables::VariableValue,
    >,
    /// Its repositories as the run saw them (the derived one included).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<crate::Repository>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_repository: Option<crate::RepositoryId>,
    /// The bindings of their folders on this computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<crate::MachineResourceBinding>,
}

/// Current [`CapturedContext::format`].
pub const CAPTURE_FORMAT: u32 = 1;

impl CapturedContext {
    /// What `profile` and `machine` hold now for a run.
    pub fn capture(profile: &crate::Profile, machine: &crate::MachineConfig, now_ms: i64) -> Self {
        let projects = profile
            .projects
            .iter()
            .map(|project| {
                let shown = project.with_derived_repositories();
                let folders = shown
                    .repositories
                    .iter()
                    .filter_map(|r| machine.binding(&r.resource).cloned())
                    .collect();
                (
                    project.id,
                    CapturedProject {
                        variables: project.variables.clone(),
                        repositories: shown.repositories,
                        default_repository: shown.default_repository,
                        folders,
                    },
                )
            })
            .collect();
        Self {
            format: CAPTURE_FORMAT,
            captured_at_ms: now_ms,
            definitions: profile.project_variables.clone(),
            projects,
        }
    }

    /// Puts what was captured back into `profile` (today's) and `machine`
    /// (this computer's now), for the run that continues: the definitions,
    /// and for each captured project that still exists its own values,
    /// repositories and folders. A project deleted since stays deleted.
    /// Nothing changes for a capture of a newer format.
    ///
    /// The stored row is checked again, never trusted: a definition that
    /// is not valid (or repeats a key) is left out, so its references are
    /// missing (`unknownVariable`); a value is checked when it resolves
    /// (`invalidValue`), as any stored value is; repositories that are not
    /// valid keep today's; and only folder bindings (`directory`) of the
    /// captured repositories' own resources are put back, and only onto a
    /// resource that is unbound or a folder today, so a capture never
    /// re-binds any other resource or changes a binding's kind (a program,
    /// say).
    pub fn apply(&self, profile: &mut crate::Profile, machine: &mut crate::MachineConfig) {
        if self.format > CAPTURE_FORMAT {
            return;
        }
        let mut keys = BTreeSet::new();
        profile.project_variables = self
            .definitions
            .iter()
            .filter(|d| d.check().is_ok() && keys.insert(d.key.clone()))
            .take(crate::variables::project_variables::MAX_PROJECT_VARIABLES)
            .cloned()
            .collect();
        for project in &mut profile.projects {
            let Some(captured) = self.projects.get(&project.id) else {
                continue;
            };
            project.variables = captured
                .variables
                .iter()
                .filter(|(key, _)| keys.contains(*key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let mut candidate = project.clone();
            candidate.repositories.clone_from(&captured.repositories);
            candidate.default_repository = captured.default_repository;
            if candidate.validate_repositories().is_err() {
                continue;
            }
            *project = candidate;
            for binding in &captured.folders {
                let own = project
                    .repositories
                    .iter()
                    .any(|r| r.resource == binding.key);
                let folder_today = machine
                    .binding(&binding.key)
                    .is_none_or(|today| today.kind == crate::ResourceKind::Directory);
                if own && binding.kind == crate::ResourceKind::Directory && folder_today {
                    machine.set_binding(binding.clone());
                }
            }
        }
    }
}

impl RunSnapshot {
    pub fn interaction(&self, node: &NodeId) -> Option<&Interaction> {
        self.waiting.get(node)
    }

    pub fn interaction_mut(&mut self, node: &NodeId) -> Option<&mut Interaction> {
        self.waiting.get_mut(node)
    }

    /// The run's project context when it started.
    pub fn initial_context(&self) -> &crate::ActiveProjectContext {
        &self.initial
    }

    /// Nodes resolved so far.
    pub fn resolved(&self) -> usize {
        self.reports.len()
    }
}

/// The version of a workflow definition a paused run keeps: a SHA-256 of
/// its stored JSON. Two definitions with the same version run the same.
pub fn definition_version(workflow: &crate::Workflow) -> String {
    use sha2::{Digest, Sha256};
    let json = serde_json::to_vec(workflow).unwrap_or_default();
    let digest = Sha256::digest(&json);
    digest
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}
