//! Parse errors without the text that was parsed.
//!
//! serde's own messages repeat the values they refuse (`invalid type:
//! string "…"`), and what was parsed (a request, a stored document, an
//! import file) may hold secrets. An error that reaches a reply, a log or
//! the app carries a [`JsonProblem`] instead: the kind of problem and where
//! it is, never what the text says there.

/// Where a text could not be parsed and what kind of problem it is, never
/// what the text says there: serde's own messages repeat the values they
/// refuse (`invalid type: string "…"`), and the text may hold secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonProblem {
    pub kind: JsonProblemKind,
    /// 1-based; 0 when the position is not known (a value that was parsed
    /// already, then refused for its shape).
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonProblemKind {
    /// Not valid JSON.
    Syntax,
    /// Valid JSON, but a field is missing or unknown, or a value has the
    /// wrong type or is not one of the allowed values.
    Shape,
    /// The text ends before the JSON does.
    Truncated,
    /// The text could not be read.
    Io,
}

impl From<&serde_json::Error> for JsonProblem {
    fn from(error: &serde_json::Error) -> Self {
        use serde_json::error::Category;
        let kind = match error.classify() {
            Category::Syntax => JsonProblemKind::Syntax,
            Category::Data => JsonProblemKind::Shape,
            Category::Eof => JsonProblemKind::Truncated,
            Category::Io => JsonProblemKind::Io,
        };
        Self {
            kind,
            line: error.line(),
            column: error.column(),
        }
    }
}

impl std::fmt::Display for JsonProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.kind {
            JsonProblemKind::Syntax => "it is not valid JSON",
            JsonProblemKind::Shape => {
                "a field is missing or not allowed, or a value has the wrong type"
            }
            JsonProblemKind::Truncated => "it ends too early (it may be incomplete)",
            JsonProblemKind::Io => "it could not be read",
        })?;
        if self.line > 0 {
            write!(f, " (line {}, column {})", self.line, self.column)?;
        }
        Ok(())
    }
}

impl From<serde_json::Error> for JsonProblem {
    fn from(error: serde_json::Error) -> Self {
        Self::from(&error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_never_repeats_the_text() {
        // serde's own message repeats the refused value.
        let error = serde_json::from_str::<std::collections::BTreeMap<String, u32>>(
            r#"{"token": "hunter2"}"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("hunter2"), "{error}");
        for text in [
            r#"{"token": "hunter2"}"#,
            r#"{"token": "hunter2"#,
            r#"{"a": hunter2}"#,
            "hunter2",
        ] {
            let error =
                serde_json::from_str::<std::collections::BTreeMap<String, u32>>(text).unwrap_err();
            let problem = JsonProblem::from(&error);
            for shown in [problem.to_string(), format!("{problem:?}")] {
                assert!(!shown.contains("hunter2"), "{shown}");
            }
        }
        let error = serde_json::from_value::<u32>(serde_json::json!("hunter2")).unwrap_err();
        let problem = JsonProblem::from(error);
        assert_eq!(problem.kind, JsonProblemKind::Shape);
        assert_eq!(problem.line, 0);
        assert_eq!(
            problem.to_string(),
            "a field is missing or not allowed, or a value has the wrong type"
        );
    }

    #[test]
    fn a_problem_says_where_it_is() {
        let error = serde_json::from_str::<u32>("\n  x").unwrap_err();
        let problem = JsonProblem::from(&error);
        assert_eq!(problem.kind, JsonProblemKind::Syntax);
        assert_eq!(
            problem.to_string(),
            "it is not valid JSON (line 2, column 3)"
        );
    }
}
