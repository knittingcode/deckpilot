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
//! | Question, date/time | `dateTime` | `answer` (`YYYY-MM-DD`, `HH:MM` or `YYYY-MM-DDTHH:MM`, local) | `out` |
//! | Question, optional or hidden | `skip` | `skipped` (`true`) | `skipped` when connected, else `out` (`false` for yes/no) |
//! | Checklist | `checklist` (checked keys) | per shown item `true`/`false`, `checked`, `total` | `out` |
//! | Checklist past its deadline | `timedOut` (sent by the caller at `due_at`) | the ticks so far, `checked`, `total`, `overdue` (`true`) | `overdue` (the branch ends when it is not connected) |
//! | Wait | `continue` | — | `out` |
//! | Wait for User | `continue` | — | `out` |
//! | Dynamic Choice | `choice` (values) | `value`, `label`, `description`, `group`, `meta_<k>`; several: `values`, `count` | `out` (`empty`, `error` before asking) |
//! | Wait for Event | the event | `eventId`, `source`, the matched fields | `out`, `timeout` |
//! | Confirm before acting | `confirm` / `yesNo` | — | the node runs, or `error` (`declined`) |
//! | Consent (Run Command) | `consent` | — | the command runs, or `error` (`command-not-allowed`) |
//! | Failure (`onError: ask`) | `retry`, `continueAfterFailure` | — | the node runs again, or `error`/`out` |
//! | Interrupted | `retry`, `markDone` | — | the node runs again, or `out` (`interrupted`) |
//!
//! Nothing ever answers for the user: a Dynamic Choice with one option, a
//! question with a default and a failure all wait until the user acts.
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
/// Longest text pattern, in characters.
pub const MAX_PATTERN_CHARS: usize = 256;
/// Compiled size limit of a text pattern, in bytes (linear-time `regex`).
const PATTERN_SIZE_LIMIT: usize = 1 << 16;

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
        /// A regular expression the whole answer must match (graph version
        /// 2; the linear-time `regex` crate, at most
        /// [`MAX_PATTERN_CHARS`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
    /// A whole number.
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
        /// The answer is a multiple of this (graph version 2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<i64>,
    },
    /// A date, a time or both, local, as ISO-8601 text (graph version 2):
    /// `YYYY-MM-DD`, `HH:MM`, `YYYY-MM-DDTHH:MM`. `min` and `max` in the
    /// same form.
    DateTime {
        mode: DateTimeMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<String>,
    },
}

/// What a date/time question asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DateTimeMode {
    Date,
    Time,
    DateTime,
}

impl DateTimeMode {
    /// Whether `text` is a valid value of this mode (a real date: no
    /// February 30th; hours 00–23, minutes 00–59).
    pub fn parses(self, text: &str) -> bool {
        match self {
            Self::Date => valid_date(text),
            Self::Time => valid_time(text),
            Self::DateTime => text
                .split_once('T')
                .is_some_and(|(date, time)| valid_date(date) && valid_time(time)),
        }
    }
}

fn digits(text: &str, count: usize) -> Option<u32> {
    (text.len() == count && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn valid_date(text: &str) -> bool {
    let mut parts = text.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Some(year), Some(month), Some(day)) = (digits(year, 4), digits(month, 2), digits(day, 2))
    else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

fn valid_time(text: &str) -> bool {
    let Some((hours, minutes)) = text.split_once(':') else {
        return false;
    };
    digits(hours, 2).is_some_and(|h| h < 24) && digits(minutes, 2).is_some_and(|m| m < 60)
}

/// A compiled text pattern, or `None` when it is not a valid one within
/// the limits.
pub(crate) fn compile_pattern(pattern: &str) -> Option<regex::Regex> {
    if pattern.is_empty() || pattern.chars().count() > MAX_PATTERN_CHARS {
        return None;
    }
    regex::RegexBuilder::new(pattern)
        .size_limit(PATTERN_SIZE_LIMIT)
        .dfa_size_limit(PATTERN_SIZE_LIMIT)
        .build()
        .ok()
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
    /// An answer is required (the default). An optional question may be
    /// skipped (graph version 2).
    #[serde(default = "default_true", skip_serializing_if = "Clone::clone")]
    pub required: bool,
    /// Shown pre-filled; resolved when the question is asked, never
    /// submitted for the user (graph version 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<super::Mapping>,
    /// The question is asked only when this holds; otherwise it is skipped
    /// without asking (graph version 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_when: Option<Predicate>,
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
    /// More items read from data when the checklist is shown (value: the
    /// item key, label: its label), after `items`; at most
    /// [`MAX_CHECKLIST_ITEMS`] in all (graph version 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items_from: Option<super::decision::DynamicSource>,
    /// Minutes after which the checklist is overdue: it ends through the
    /// `overdue` port with the ticks so far (the branch ends when the port
    /// is not connected) (graph version 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_minutes: Option<u32>,
}

/// Whether only graph version 2 has the question as configured.
pub(crate) fn question_is_version_2(question: &Question) -> bool {
    !question.required
        || question.default.is_some()
        || question.visible_when.is_some()
        || match &question.answer {
            AnswerSpec::DateTime { .. } => true,
            AnswerSpec::Text { pattern, .. } => pattern.is_some(),
            AnswerSpec::Number { step, .. } => step.is_some(),
            _ => false,
        }
}

/// Whether only graph version 2 has the checklist as configured.
pub(crate) fn checklist_is_version_2(checklist: &Checklist) -> bool {
    checklist.items_from.is_some() || checklist.deadline_minutes.is_some()
}

/// Whether a question may be skipped (optional, or shown only when its
/// condition holds).
pub fn question_may_skip(question: &Question) -> bool {
    !question.required || question.visible_when.is_some()
}

/// The ports a question offers.
pub(crate) fn question_ports(question: &Question) -> Vec<Port> {
    let mut ports = match &question.answer {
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
    };
    if question_may_skip(question) {
        ports.push(Port::Skipped);
    }
    ports
}

/// The port a skipped question takes: `skipped` when connected, else
/// `false` for a yes/no question and `out` for the others (a branching
/// choice without `skipped` ends its branch).
pub(crate) fn skip_port(question: &Question, connected: &BTreeSet<Port>) -> Option<Port> {
    if connected.contains(&Port::Skipped) {
        return Some(Port::Skipped);
    }
    match &question.answer {
        AnswerSpec::YesNo => Some(Port::False),
        AnswerSpec::Choice {
            branch: true,
            multiple: false,
            from_projects: false,
            ..
        } => None,
        _ => Some(Port::Out),
    }
}

/// The outputs a question or checklist provides, for validation and the
/// editor's output pickers — and those of the other nodes the engine
/// itself runs (Dynamic Choice, Run Command, Build URL, Wait for Event,
/// State Transition).
#[allow(clippy::too_many_lines)] // One arm per kind of node.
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
            AnswerSpec::DateTime { .. } => {
                vec![OutputSpec::new("answer", "Answer", ValueKind::Text)]
            }
        }
        .into_iter()
        .map(|output| {
            // A skipped question has no answer.
            if question_may_skip(question) {
                output.optional()
            } else {
                output
            }
        })
        .chain(
            question_may_skip(question)
                .then(|| OutputSpec::new("skipped", "Skipped", ValueKind::Boolean).optional()),
        )
        .collect(),
        NodeKind::DynamicChoice(choice) => {
            let mut outputs = if choice.multiple {
                vec![
                    OutputSpec::new("values", "Chosen values", ValueKind::Text),
                    OutputSpec::new("count", "Number chosen", ValueKind::Integer),
                ]
            } else {
                // Options read from a sensitive output (the node's explicit
                // flag): their texts stay sensitive (out of history and
                // events, never shown again). The chosen `value` is the
                // user's explicit pick of a bounded key (at most 256
                // characters, one line) and stays usable, for example in a
                // Build URL.
                let shown = |spec: OutputSpec| {
                    if choice.shows_sensitive_source {
                        spec.sensitive()
                    } else {
                        spec
                    }
                };
                let mut outputs = vec![
                    OutputSpec::new("value", "Value", ValueKind::Text),
                    shown(OutputSpec::new("label", "Label", ValueKind::Text)),
                    shown(
                        OutputSpec::new("description", "Description", ValueKind::Text).optional(),
                    ),
                    shown(OutputSpec::new("group", "Group", ValueKind::Text).optional()),
                ];
                outputs.extend(choice.options.map.metadata.keys().map(|key| {
                    shown(OutputSpec::new(format!("meta_{key}"), key, ValueKind::Text).optional())
                }));
                outputs
            };
            outputs.push(OutputSpec::new("errorCode", "Error code", ValueKind::Text).optional());
            outputs
        }
        NodeKind::Command(_) => super::command::command_outputs(),
        NodeKind::Terminal(_) => super::command::terminal_outputs(),
        NodeKind::BuildUrl(_) => vec![
            OutputSpec::new("url", "URL", ValueKind::Url),
            OutputSpec::new("errorCode", "Error code", ValueKind::Text).optional(),
        ],
        NodeKind::WaitEvent { match_fields, .. } => {
            let mut outputs = vec![
                OutputSpec::new("eventId", "Event", ValueKind::Text).optional(),
                OutputSpec::new("source", "Source", ValueKind::Text).optional(),
                OutputSpec::new("timedOut", "Timed out", ValueKind::Boolean),
            ];
            outputs.extend(
                match_fields
                    .keys()
                    .map(|key| OutputSpec::new(key, key, ValueKind::Text).optional()),
            );
            outputs
        }
        NodeKind::Transition { .. } => vec![
            OutputSpec::new("state", "State", ValueKind::Text),
            OutputSpec::new("previous", "Previous state", ValueKind::Text).optional(),
            OutputSpec::new("errorCode", "Error code", ValueKind::Text).optional(),
        ],
        NodeKind::Checklist(checklist) => {
            let mut outputs = vec![
                OutputSpec::new("checked", "Items ticked", ValueKind::Integer),
                OutputSpec::new("total", "Items shown", ValueKind::Integer),
            ];
            if checklist.deadline_minutes.is_some() {
                outputs.push(OutputSpec::new("overdue", "Overdue", ValueKind::Boolean).optional());
            }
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
        /// The question may be skipped (`skip`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        optional: bool,
        /// The value shown pre-filled, resolved when asked; the user still
        /// answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Checklist {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        /// Only the items shown (conditions held).
        items: Vec<PendingItem>,
        completion: Completion,
        auto_continue: bool,
        /// Minutes after it was asked until it is overdue (graph format
        /// 2); `None`: no deadline.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deadline_minutes: Option<u32>,
        /// When it is overdue, in milliseconds since the Unix epoch; set
        /// by the caller when the run suspends, which then answers
        /// [`Answer::TimedOut`] at that time.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    Wait {
        minutes: u32,
        /// When the wait is over, in milliseconds since the Unix epoch;
        /// set by the caller when the run suspends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at: Option<u64>,
    },
    /// Wait for User: continues when the user says so (`continue`).
    #[serde(rename_all = "camelCase")]
    WaitForUser {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        prompt: String,
    },
    /// Options read from data ([`super::decision`]); answered with
    /// `choice` (values). Option texts are plain text, never markup.
    #[serde(rename_all = "camelCase")]
    DynamicChoice {
        prompt: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        description: String,
        options: Vec<super::decision::DynamicOption>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        multiple: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
    },
    /// A Run Command node's program is not allowed on this computer yet:
    /// allowing it adds exactly this file to the allow-list (`consent`).
    #[serde(rename_all = "camelCase")]
    Consent {
        /// The program as it would run (canonical path), never arguments.
        executable: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_directory: Option<String>,
    },
    /// A node asks before it acts ([`super::ConfirmSpec`]); `target` is
    /// what it would act on (a URL, a program), never arguments or secrets.
    #[serde(rename_all = "camelCase")]
    ConfirmAction {
        prompt: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        target: String,
    },
    /// A node failed and asks what to do (`onError: ask`): `retry`,
    /// `continueAfterFailure`, or cancel the run.
    #[serde(rename_all = "camelCase")]
    Failure { code: String, message: String },
    /// A node that acts was running when the run stopped (the agent or the
    /// computer stopped): whether it finished is unknown, so it is never
    /// run again by itself (decision 11): `retry`, `markDone`, or cancel.
    #[serde(rename_all = "camelCase")]
    Interrupted { effect: super::ActionEffect },
    /// Wait for Event: continues when an event of `source` arrives
    /// (matching `match`), or at `due_at` through `timeout`.
    #[serde(rename_all = "camelCase")]
    Event {
        source: String,
        #[serde(default, rename = "match", skip_serializing_if = "BTreeMap::is_empty")]
        match_fields: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_minutes: Option<u32>,
        /// Set by the caller when the run suspends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at: Option<u64>,
    },
    /// Interactive Terminal, or `terminal.run` in wait mode: a terminal
    /// session of the agent runs `program` (never its arguments here); the
    /// run continues when the session ends (`sessionFinished`, from the
    /// agent) or the user continues (`continue`).
    #[serde(rename_all = "camelCase")]
    TerminalSession { session: u64, program: String },
}

impl InteractionKind {
    /// Whether only a client of graph version 2 (IPC protocol 26) knows
    /// this kind of interaction, or the answer it holds.
    pub fn is_version_2(&self) -> bool {
        match self {
            Self::Question { answer, .. } => matches!(answer, AnswerSpec::DateTime { .. }),
            Self::Checklist { .. } | Self::Wait { .. } => false,
            Self::WaitForUser { .. }
            | Self::DynamicChoice { .. }
            | Self::Consent { .. }
            | Self::ConfirmAction { .. }
            | Self::Failure { .. }
            | Self::Interrupted { .. }
            | Self::Event { .. }
            | Self::TerminalSession { .. } => true,
        }
    }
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
    /// A Wait is over; the user continues a Wait for User.
    Continue,
    /// A date/time question's answer.
    DateTime {
        value: String,
    },
    /// An optional question is skipped.
    Skip,
    /// The user allows (or not) the program of a consent interaction.
    Consent {
        allow: bool,
    },
    /// Run the failed or interrupted node again: an explicit choice.
    Retry,
    /// Go on after a failure: through `error` when connected, else `out`.
    ContinueAfterFailure,
    /// The interrupted node did finish: go on through `out` with no
    /// outputs (`interrupted`: `true`).
    MarkDone,
    /// A Wait for Event's event (delivered by the agent, never a user).
    Event {
        id: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        fields: BTreeMap<String, String>,
    },
    /// A Wait for Event's time is over, or a checklist's deadline passed
    /// (delivered by the agent).
    TimedOut,
    /// An Interactive Terminal's session ended with `exit_code`
    /// (delivered by an agent before 0.22, never a user; still accepted).
    #[serde(rename_all = "camelCase")]
    SessionEnded {
        exit_code: i32,
    },
    /// A waited-for terminal session ended, however it ended: an exit
    /// code, a signal, stopped, or lost (delivered by the agent, never a
    /// user).
    SessionFinished {
        result: crate::terminal::TerminalResult,
    },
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
            (InteractionKind::Question { optional, .. }, Answer::Skip) => {
                if *optional {
                    Ok(accepted(
                        single("skipped", "true".into()),
                        Port::Skipped,
                        "skipped",
                    ))
                } else {
                    Err("an answer is required".into())
                }
            }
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
                        pattern,
                        ..
                    },
                    Answer::Text { value },
                ) => {
                    if let Some(pattern) = pattern
                        && !compile_pattern(&format!("^(?:{pattern})$"))
                            .is_some_and(|re| re.is_match(value))
                    {
                        return Err("the answer does not have the required form".into());
                    }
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
                (AnswerSpec::Number { min, max, step }, Answer::Number { value }) => {
                    if let Some(step) = step.filter(|s| *s > 0)
                        && value.rem_euclid(step) != 0
                    {
                        return Err(format!("the number must be a multiple of {step}"));
                    }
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
                (AnswerSpec::DateTime { mode, min, max }, Answer::DateTime { value }) => {
                    if !mode.parses(value) {
                        return Err(match mode {
                            DateTimeMode::Date => "enter a date as YYYY-MM-DD",
                            DateTimeMode::Time => "enter a time as HH:MM",
                            DateTimeMode::DateTime => "enter a date and time as YYYY-MM-DDTHH:MM",
                        }
                        .into());
                    }
                    // ISO-8601 text of one form orders like the values.
                    if min.as_ref().is_some_and(|min| value < min) {
                        return Err("the answer is before the earliest allowed".into());
                    }
                    if max.as_ref().is_some_and(|max| value > max) {
                        return Err("the answer is after the latest allowed".into());
                    }
                    Ok(accepted(
                        single("answer", value.clone()),
                        Port::Out,
                        "answered",
                    ))
                }
                _ => Err("this answer does not fit the question".into()),
            },
            (InteractionKind::WaitForUser { .. }, Answer::Continue) => {
                Ok(accepted(BTreeMap::new(), Port::Out, "continued"))
            }
            (
                InteractionKind::DynamicChoice {
                    options,
                    multiple,
                    min,
                    max,
                    ..
                },
                Answer::Choice { selected },
            ) => accept_dynamic(options, *multiple, (*min, *max), selected),
            (InteractionKind::Consent { .. }, Answer::Consent { allow }) => Ok(accepted(
                single("consented", allow.to_string()),
                if *allow { Port::Out } else { Port::Error },
                if *allow { "allowed" } else { "not allowed" },
            )),
            (InteractionKind::ConfirmAction { .. }, Answer::Confirm) => {
                Ok(accepted(BTreeMap::new(), Port::Out, "confirmed"))
            }
            (InteractionKind::ConfirmAction { .. }, Answer::YesNo { value }) => Ok(accepted(
                BTreeMap::new(),
                if *value { Port::Out } else { Port::Error },
                if *value { "confirmed" } else { "declined" },
            )),
            (
                InteractionKind::Failure { .. } | InteractionKind::Interrupted { .. },
                Answer::Retry,
            ) => Ok(accepted(BTreeMap::new(), Port::Out, "retry")),
            (InteractionKind::Failure { .. }, Answer::ContinueAfterFailure) => Ok(accepted(
                BTreeMap::new(),
                Port::Error,
                "continued after the failure",
            )),
            (InteractionKind::Interrupted { .. }, Answer::MarkDone) => Ok(accepted(
                single("interrupted", "true".into()),
                Port::Out,
                "marked as done",
            )),
            (
                InteractionKind::Event {
                    source,
                    match_fields,
                    ..
                },
                Answer::Event { id, fields },
            ) => {
                if match_fields
                    .iter()
                    .any(|(key, value)| fields.get(key) != Some(value))
                {
                    return Err("the event does not match".into());
                }
                let mut outputs: BTreeMap<String, String> = match_fields
                    .keys()
                    .filter_map(|key| Some((key.clone(), fields.get(key)?.clone())))
                    .collect();
                outputs.insert("eventId".into(), id.clone());
                outputs.insert("source".into(), source.clone());
                outputs.insert("timedOut".into(), "false".into());
                Ok(accepted(outputs, Port::Out, "the event arrived"))
            }
            // The deadline passed before the checklist was complete: it
            // ends through `overdue` with the ticks so far.
            (
                InteractionKind::Checklist {
                    items,
                    deadline_minutes: Some(_),
                    ..
                },
                Answer::TimedOut,
            ) => {
                let mut outputs: BTreeMap<String, String> = items
                    .iter()
                    .map(|item| (item.key.clone(), item.checked.to_string()))
                    .collect();
                let ticked = items.iter().filter(|i| i.checked).count();
                outputs.insert("checked".into(), ticked.to_string());
                outputs.insert("total".into(), items.len().to_string());
                outputs.insert("overdue".into(), "true".into());
                Ok(accepted(
                    outputs,
                    Port::Overdue,
                    &format!("overdue: {ticked} of {} items done", items.len()),
                ))
            }
            (InteractionKind::Event { .. }, Answer::TimedOut) => Ok(accepted(
                single("timedOut", "true".into()),
                Port::Timeout,
                "no event arrived in time",
            )),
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
            (InteractionKind::TerminalSession { .. }, Answer::SessionEnded { exit_code }) => {
                Ok(accepted(
                    BTreeMap::from([
                        ("exitCode".to_owned(), exit_code.to_string()),
                        ("ended".to_owned(), "true".to_owned()),
                    ]),
                    Port::Out,
                    "the terminal session ended",
                ))
            }
            // Only the session the run waits for ends it.
            (
                InteractionKind::TerminalSession { session, .. },
                Answer::SessionFinished { result },
            ) if result.session == *session => {
                let mut outputs = result.outputs();
                outputs.insert("ended".to_owned(), "true".to_owned());
                Ok(accepted(
                    outputs,
                    if result.status == crate::terminal::TerminalStatus::Succeeded {
                        Port::Out
                    } else {
                        Port::Error
                    },
                    "the terminal session ended",
                ))
            }
            (InteractionKind::TerminalSession { session, .. }, Answer::Continue) => Ok(accepted(
                BTreeMap::from([
                    ("ended".to_owned(), "false".to_owned()),
                    ("session".to_owned(), session.to_string()),
                    (
                        "status".to_owned(),
                        crate::terminal::TerminalStatus::Started.as_str().to_owned(),
                    ),
                ]),
                Port::Out,
                "continued",
            )),
            (InteractionKind::Wait { .. }, Answer::Continue) => {
                Ok(accepted(BTreeMap::new(), Port::Out, "waited"))
            }
            _ => Err("this answer does not fit what the workflow waits for".into()),
        }
    }
}

fn accept_dynamic(
    options: &[super::decision::DynamicOption],
    multiple: bool,
    (min, max): (Option<u32>, Option<u32>),
    selected: &[String],
) -> Result<Accepted, String> {
    let unique: BTreeSet<&String> = selected.iter().collect();
    if unique.len() != selected.len() {
        return Err("an option is chosen twice".into());
    }
    if selected
        .iter()
        .any(|value| !options.iter().any(|o| &o.value == value))
    {
        return Err("that is not one of the options".into());
    }
    if !multiple {
        let [value] = selected else {
            return Err("choose exactly one option".into());
        };
        let Some(option) = options.iter().find(|o| &o.value == value) else {
            return Err("that is not one of the options".into());
        };
        let mut outputs = BTreeMap::from([
            ("value".to_owned(), option.value.clone()),
            ("label".to_owned(), option.label.clone()),
        ]);
        if !option.description.is_empty() {
            outputs.insert("description".into(), option.description.clone());
        }
        if !option.group.is_empty() {
            outputs.insert("group".into(), option.group.clone());
        }
        for (key, value) in &option.metadata {
            outputs.insert(format!("meta_{key}"), value.clone());
        }
        return Ok(Accepted {
            outputs,
            port: Port::Out,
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
    let chosen: Vec<&str> = options
        .iter()
        .filter(|o| selected.contains(&o.value))
        .map(|o| o.value.as_str())
        .collect();
    Ok(Accepted {
        outputs: BTreeMap::from([
            ("values".to_owned(), chosen.join(",")),
            ("count".to_owned(), count.to_string()),
        ]),
        port: Port::Out,
        message: format!("chose {count} options"),
    })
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
    /// The workflow revision the run started on (version 3); the frozen
    /// definition stored with the snapshot is what runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    /// The run's business state (version 3, [`super::states`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_state: Option<String>,
    /// Where the run was before each interactive node it reached, newest
    /// last, at most [`MAX_CHECKPOINTS`] (version 3): what going back
    /// restores.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) checkpoints: Vec<Checkpoint>,
    /// Nodes that act and were running when the snapshot was stored
    /// (version 3, decision 11): the engine hands the caller a snapshot
    /// with them before such a node starts, and one without them once it
    /// finished ([`super::command::EffectJournal`]). A snapshot read back
    /// with one is a run that stopped mid-action: that node asks the user
    /// (retry, mark as done, cancel) and never runs again by itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_flight: Vec<InFlight>,
    /// A test run's mocks and settings (version 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<super::test_mode::TestRun>,
}

/// Current [`RunSnapshot::version`]: 2 adds [`RunSnapshot::captured`], 3
/// the revision, business state, checkpoints, in-flight marker and test
/// settings. Snapshots of versions 1 and 2 still resume.
pub const SNAPSHOT_VERSION: u32 = 3;

/// Checkpoints a snapshot keeps.
pub const MAX_CHECKPOINTS: usize = 8;

/// A node that acts, running when the snapshot was stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InFlight {
    pub node: NodeId,
    pub effect: super::ActionEffect,
    /// Milliseconds since the Unix epoch.
    pub started_at_ms: i64,
}

/// The run's state just before it reached an interactive node: what Back
/// restores. `effect` is the strongest effect of the nodes resolved since
/// (a later node that acts makes going back impossible), with the first
/// such node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Checkpoint {
    /// The interactive node it was taken at.
    pub node: NodeId,
    pub taken: BTreeMap<NodeId, BTreeSet<Port>>,
    pub contexts: BTreeMap<NodeId, super::executor::Carried>,
    pub variables: BTreeMap<NodeId, super::executor::Variables>,
    pub outputs: super::mapping::Outputs,
    pub reports: Vec<super::NodeReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_state: Option<String>,
    /// The first node resolved since that opens or changes something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<NodeId>,
}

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

    /// The interactive node going back would return to, if the run may go
    /// back: the newest checkpoint before the current one, with no node
    /// since it that opens or changes something. `Err` names the node that
    /// prevents it (or is `None` when there is nothing to go back to).
    pub fn back_target(&self) -> Result<NodeId, Option<NodeId>> {
        let Some(checkpoint) = self.checkpoints.iter().rev().nth(1) else {
            return Err(None);
        };
        // What ran between the previous interactive node and this one.
        let blocker = self.checkpoints.last().and_then(|c| c.blocked_by.clone());
        match blocker {
            Some(node) => Err(Some(node)),
            None => Ok(checkpoint.node.clone()),
        }
    }

    /// Goes back to the interactive node before the current one
    /// ([`RunSnapshot::back_target`]): the run is as it was when it first
    /// reached that node, which asks again. `Err` names the node that
    /// prevents it, as `back_target` does.
    pub fn rewind(&mut self) -> Result<NodeId, Option<NodeId>> {
        let target = self.back_target()?;
        self.checkpoints.pop();
        let checkpoint = self.checkpoints.pop().ok_or(None)?;
        self.taken = checkpoint.taken;
        self.contexts = checkpoint.contexts;
        self.variables = checkpoint.variables;
        self.outputs = checkpoint.outputs;
        self.reports = checkpoint.reports;
        self.business_state = checkpoint.business_state;
        self.waiting.clear();
        Ok(target)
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
