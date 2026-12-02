//! Dynamic Choice: a question whose options come from data the run already
//! has — an earlier node's output (a command's `stdout`, an HTTP body, a
//! plugin action's result) or a variable — never from a source of its own.
//! Producing the data is another node's job, with its own permissions; this
//! node only parses what it is given.
//!
//! Two formats, both bounded and without regular expressions:
//!
//! * `json`: an RFC 6901 pointer to an array; each item is mapped with
//!   pointers (`/key`, `/fields/summary`);
//! * `lines`: one item per line, split on a delimiter (tab, pipe, comma or
//!   whitespace) into named columns; an item is mapped with `/<column>`.
//!
//! Every problem has a stable code ([`ChoiceError::code`]): the node takes
//! its `error` port (output `errorCode`) or fails the run. An empty list
//! takes the `empty` port. One option is still asked: the engine never
//! chooses for the user.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::Reference;
use crate::variables::VariableRef;

/// Largest source text, in bytes.
pub const MAX_SOURCE_BYTES: usize = 256 * 1024;
/// Most options.
pub const MAX_DYNAMIC_OPTIONS: usize = 200;
/// Longest option value, in characters.
pub const MAX_VALUE_CHARS: usize = 256;
/// Longest option label, in characters.
pub const MAX_LABEL_CHARS: usize = 500;
/// Longest option description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 2000;
/// Most metadata fields of an option, and their longest value.
pub const MAX_METADATA: usize = 8;
pub const MAX_METADATA_CHARS: usize = 500;
/// Most columns of the lines format.
pub const MAX_COLUMNS: usize = 16;
/// Most lines the lines format reads.
pub const MAX_LINES: usize = 10_000;

/// Where the options come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ChoiceSource {
    /// An earlier node's output.
    Output { reference: Reference },
    /// A variable of any root (`projects.current.tasks_json`, …).
    Variable { reference: VariableRef },
}

/// How the source text is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ChoiceFormat {
    /// JSON; `items` points to the array of items (`""`: the whole
    /// document).
    Json {
        #[serde(default)]
        items: String,
    },
    /// Text, one item per line.
    #[serde(rename_all = "camelCase")]
    Lines {
        /// Lines skipped at the start (a header).
        #[serde(default)]
        skip_lines: u32,
        delimiter: Delimiter,
        /// The columns' names, in order; an item is mapped with
        /// `/<column>`. The last column takes the rest of the line.
        columns: Vec<String>,
    },
}

/// What separates the columns of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Delimiter {
    Tab,
    Pipe,
    Comma,
    /// One or more spaces or tabs.
    Whitespace,
}

/// How an item becomes an option: pointers into the item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceMap {
    /// What the answer holds.
    pub value: String,
    /// What the user sees.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Options with the same group are shown together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// More values the chosen option gives as outputs (`meta_<key>`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

/// Options read from data: where, how, and how items become options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicSource {
    pub source: ChoiceSource,
    pub format: ChoiceFormat,
    pub map: ChoiceMap,
}

/// The Dynamic Choice node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicChoice {
    /// What is asked; may contain `{{ … }}` placeholders.
    pub prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(flatten)]
    pub options: DynamicSource,
    /// Several options may be chosen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    /// The source is sensitive (a command's output, a response body) and
    /// the user explicitly allows showing values derived from it as options
    /// (decision 4). Without it a sensitive source is refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shows_sensitive_source: bool,
}

/// One option read from data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

/// Why the options could not be read. The message never contains the data.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChoiceError {
    #[error("the source has no value: the node that provides it did not succeed")]
    SourceMissing,
    #[error("the source is larger than {} KiB", MAX_SOURCE_BYTES / 1024)]
    SourceTooLarge,
    #[error("the source is not valid JSON")]
    InvalidJson,
    #[error("the items are not a JSON array")]
    NotArray,
    #[error("item {index} has no `{field}`")]
    MissingField { index: usize, field: String },
    #[error("the value of item {index} appears more than once")]
    DuplicateValue { index: usize },
    #[error("there are more than {MAX_DYNAMIC_OPTIONS} options")]
    TooMany,
    #[error("the value of item {index} is empty, too long or has a line break")]
    InvalidValue { index: usize },
    #[error("there are no options")]
    Empty,
}

impl ChoiceError {
    /// The stable code (the node's `errorCode` output).
    pub fn code(&self) -> &'static str {
        match self {
            Self::SourceMissing => "choice-source-missing",
            Self::SourceTooLarge => "choice-source-too-large",
            Self::InvalidJson => "choice-invalid-json",
            Self::NotArray => "choice-not-array",
            Self::MissingField { .. } => "choice-missing-field",
            Self::DuplicateValue { .. } => "choice-duplicate-value",
            Self::TooMany => "choice-too-many",
            Self::InvalidValue { .. } => "choice-invalid-value",
            Self::Empty => "choice-empty",
        }
    }
}

/// Whether `pointer` is an RFC 6901 pointer (`""` or `/…` with `~0`/`~1`
/// escapes only).
pub fn valid_pointer(pointer: &str) -> bool {
    if pointer.is_empty() {
        return true;
    }
    if !pointer.starts_with('/') || pointer.chars().any(char::is_control) {
        return false;
    }
    let mut chars = pointer.chars();
    while let Some(c) = chars.next() {
        if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

/// The column names a lines format maps from: `/<column>`.
fn column_pointer(columns: &[String], pointer: &str) -> Option<usize> {
    let name = pointer.strip_prefix('/')?;
    columns.iter().position(|c| c == name)
}

/// Problems of a source's configuration, for the validator.
pub fn configuration_problems(source: &DynamicSource) -> Vec<String> {
    let mut problems = Vec::new();
    let map = &source.map;
    let mut pointers: Vec<(&str, &str)> = vec![("value", &map.value), ("label", &map.label)];
    if let Some(description) = &map.description {
        pointers.push(("description", description));
    }
    if let Some(group) = &map.group {
        pointers.push(("group", group));
    }
    pointers.extend(map.metadata.values().map(|p| ("metadata", p.as_str())));
    if map.metadata.len() > MAX_METADATA {
        problems.push(format!(
            "an option has at most {MAX_METADATA} metadata fields"
        ));
    }
    for key in map.metadata.keys() {
        if !super::mapping::is_value_key(key) {
            problems.push(format!(
                "`{key}` is not a valid metadata key: use letters, digits and `_`"
            ));
        }
    }
    match &source.format {
        ChoiceFormat::Json { items } => {
            if !valid_pointer(items) {
                problems.push(format!("`{items}` is not a JSON pointer"));
            }
            for (what, pointer) in &pointers {
                if !valid_pointer(pointer) || pointer.is_empty() && *what != "metadata" {
                    problems.push(format!("the {what} pointer `{pointer}` is not valid"));
                }
            }
        }
        ChoiceFormat::Lines { columns, .. } => {
            if columns.is_empty() || columns.len() > MAX_COLUMNS {
                problems.push(format!("the lines format has 1 to {MAX_COLUMNS} columns"));
            }
            let mut seen = BTreeSet::new();
            for column in columns {
                if !super::mapping::is_value_key(column) || !seen.insert(column) {
                    problems.push(format!("the column `{column}` is not valid or repeated"));
                }
            }
            for (what, pointer) in &pointers {
                if column_pointer(columns, pointer).is_none() {
                    problems.push(format!("the {what} `{pointer}` names no column"));
                }
            }
        }
    }
    problems
}

/// The options `text` holds, read with `source`'s format and map: all of
/// them or an error, never a partial list. An empty list is
/// [`ChoiceError::Empty`].
pub fn read_options(source: &DynamicSource, text: &str) -> Result<Vec<DynamicOption>, ChoiceError> {
    if text.len() > MAX_SOURCE_BYTES {
        return Err(ChoiceError::SourceTooLarge);
    }
    let document: Option<serde_json::Value> = match &source.format {
        ChoiceFormat::Json { .. } => {
            Some(serde_json::from_str(text).map_err(|_| ChoiceError::InvalidJson)?)
        }
        ChoiceFormat::Lines { .. } => None,
    };
    let items: Vec<Item> = match (&source.format, &document) {
        (ChoiceFormat::Json { items }, Some(document)) => {
            let array = document
                .pointer(items)
                .and_then(serde_json::Value::as_array)
                .ok_or(ChoiceError::NotArray)?;
            if array.len() > MAX_DYNAMIC_OPTIONS {
                return Err(ChoiceError::TooMany);
            }
            array.iter().map(Item::Json).collect()
        }
        (ChoiceFormat::Json { .. }, None) => Vec::new(),
        (
            ChoiceFormat::Lines {
                skip_lines,
                delimiter,
                columns,
            },
            _,
        ) => {
            let mut items = Vec::new();
            for line in text
                .lines()
                .take(MAX_LINES)
                .skip(usize::try_from(*skip_lines).unwrap_or(usize::MAX))
            {
                if line.trim().is_empty() {
                    continue;
                }
                if items.len() == MAX_DYNAMIC_OPTIONS {
                    return Err(ChoiceError::TooMany);
                }
                items.push(Item::Columns(split(line, *delimiter, columns.len())));
            }
            items
        }
    };
    if items.is_empty() {
        return Err(ChoiceError::Empty);
    }
    let columns: &[String] = match &source.format {
        ChoiceFormat::Lines { columns, .. } => columns,
        ChoiceFormat::Json { .. } => &[],
    };
    let map = &source.map;
    let mut values = BTreeSet::new();
    let mut options = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let field = |pointer: &str| item.field(pointer, columns);
        let required = |what: &str, pointer: &str| {
            field(pointer)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| ChoiceError::MissingField {
                    index,
                    field: what.to_owned(),
                })
        };
        let value = required("value", &map.value)?;
        if value.chars().count() > MAX_VALUE_CHARS
            || value.chars().any(char::is_control)
            || value.trim() != value
        {
            return Err(ChoiceError::InvalidValue { index });
        }
        if !values.insert(value.clone()) {
            return Err(ChoiceError::DuplicateValue { index });
        }
        let label = plain(&required("label", &map.label)?, MAX_LABEL_CHARS);
        let optional = |pointer: &Option<String>, max: usize| {
            pointer
                .as_deref()
                .and_then(field)
                .map(|v| plain(&v, max))
                .unwrap_or_default()
        };
        let metadata = map
            .metadata
            .iter()
            .filter_map(|(key, pointer)| {
                field(pointer).map(|v| (key.clone(), plain(&v, MAX_METADATA_CHARS)))
            })
            .collect();
        options.push(DynamicOption {
            value,
            label,
            description: optional(&map.description, MAX_DESCRIPTION_CHARS),
            group: optional(&map.group, MAX_LABEL_CHARS),
            metadata,
        });
    }
    Ok(options)
}

/// Text for a person: one line (line breaks and other control characters
/// become spaces), trimmed, cut to `max` characters. Shown as plain text,
/// never as markup.
fn plain(text: &str, max: usize) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    line.trim().chars().take(max).collect()
}

/// One item of the source.
enum Item<'a> {
    Json(&'a serde_json::Value),
    Columns(Vec<&'a str>),
}

impl Item<'_> {
    /// The text at `pointer`: a JSON string, number or boolean (never an
    /// object or array), or a column.
    fn field(&self, pointer: &str, columns: &[String]) -> Option<String> {
        match self {
            Self::Json(item) => match item.pointer(pointer)? {
                serde_json::Value::String(text) => Some(text.clone()),
                serde_json::Value::Number(number) => Some(number.to_string()),
                serde_json::Value::Bool(flag) => Some(flag.to_string()),
                _ => None,
            },
            Self::Columns(values) => {
                let index = column_pointer(columns, pointer)?;
                values.get(index).map(|v| (*v).to_owned())
            }
        }
    }
}

/// `line` split into at most `count` columns; the last takes the rest.
fn split(line: &str, delimiter: Delimiter, count: usize) -> Vec<&str> {
    let count = count.max(1);
    match delimiter {
        Delimiter::Whitespace => {
            let mut columns = Vec::with_capacity(count);
            let mut rest = line.trim();
            while columns.len() + 1 < count {
                let Some(end) = rest.find([' ', '\t']) else {
                    break;
                };
                columns.push(&rest[..end]);
                rest = rest[end..].trim_start();
            }
            if !rest.is_empty() {
                columns.push(rest);
            }
            columns
        }
        Delimiter::Tab | Delimiter::Pipe | Delimiter::Comma => {
            let separator = match delimiter {
                Delimiter::Tab => '\t',
                Delimiter::Pipe => '|',
                _ => ',',
            };
            line.splitn(count, separator).map(str::trim).collect()
        }
    }
}
