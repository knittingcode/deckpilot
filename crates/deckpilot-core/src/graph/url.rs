//! Build URL: a web address from a base and parts, each part encoded for
//! where it goes (design D10). The base comes from a variable or a literal
//! (for example `{{ projects.current.jira_base_url }}`, decision 14) and
//! fixes the origin: path segments, query values and the fragment are
//! percent-encoded, so no value can change the scheme, host or port, add
//! a path level, start a query or a fragment. The result must keep the
//! base's origin and be at most [`MAX_URL_CHARS`] characters. Building a
//! URL opens nothing and sends nothing; opening it is another node's.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::Mapping;

/// Longest URL built, in characters.
pub const MAX_URL_CHARS: usize = 4096;
/// Most path segments and query parameters, each.
pub const MAX_URL_PARTS: usize = 16;

/// A query parameter: its name (fixed) and its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryParameter {
    pub name: String,
    pub value: Mapping,
}

/// The Build URL node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildUrl {
    /// An absolute `https://` URL (or `http://` with `allow_http`), from a
    /// variable or typed; its path, if any, is kept.
    pub base: Mapping,
    /// Path segments appended to the base's path, each encoded as one
    /// segment (a `/` in a value is `%2F`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<Mapping>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub query: Vec<QueryParameter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fragment: Option<Mapping>,
    /// Allows a plain `http://` base (a local service).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_http: bool,
}

/// Why no URL was built. Messages name the part, never its value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UrlError {
    #[error("the base is not an absolute https URL with a host")]
    InvalidBase,
    #[error("the base uses a scheme that is not allowed")]
    SchemeNotAllowed,
    #[error("the base has a user name or password")]
    Credentials,
    #[error("the URL would leave the base's origin")]
    OriginChanged,
    #[error("the URL is longer than {MAX_URL_CHARS} characters")]
    TooLong,
    /// A path segment that is `.` or `..`: a URL reads it as a move up a
    /// level, encoded or not, so it is refused.
    #[error("a path segment is `.` or `..`")]
    DotSegment,
}

impl UrlError {
    /// Stable code of the node's `errorCode` output.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidBase | Self::Credentials => "url-base-invalid",
            Self::SchemeNotAllowed => "url-scheme-not-allowed",
            Self::OriginChanged => "url-origin-changed",
            Self::TooLong => "url-too-long",
            Self::DotSegment => "url-segment-invalid",
        }
    }
}

/// The URL from a resolved base and parts.
pub fn build(
    base: &str,
    allow_http: bool,
    segments: &[String],
    query: &[(String, String)],
    fragment: Option<&str>,
) -> Result<String, UrlError> {
    let parsed = url::Url::parse(base.trim()).map_err(|_| UrlError::InvalidBase)?;
    match parsed.scheme() {
        "https" => {}
        "http" if allow_http => {}
        _ => return Err(UrlError::SchemeNotAllowed),
    }
    if parsed.host_str().is_none_or(str::is_empty) || parsed.cannot_be_a_base() {
        return Err(UrlError::InvalidBase);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(UrlError::Credentials);
    }
    let origin = parsed.origin();
    let mut url = parsed;
    if !segments.is_empty() {
        let mut path = url.path().trim_end_matches('/').to_owned();
        for segment in segments {
            if matches!(segment.as_str(), "." | "..") {
                return Err(UrlError::DotSegment);
            }
            path.push('/');
            path.push_str(&encode_segment(segment));
        }
        // Every segment is encoded already: `set_path` keeps `%XX` as it
        // is and cannot see a `/`, `?`, `#`, `.` or `..` from a value.
        url.set_path(&path);
    }
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (name, value) in query {
            pairs.append_pair(name, value);
        }
    }
    if let Some(fragment) = fragment {
        url.set_fragment(Some(fragment));
    }
    if url.origin() != origin {
        return Err(UrlError::OriginChanged);
    }
    let text = url.to_string();
    if text.chars().count() > MAX_URL_CHARS {
        return Err(UrlError::TooLong);
    }
    Ok(text)
}

/// One path segment, percent-encoded: unreserved characters and the
/// sub-delimiters `!$&'()*+,;=:@` stay, everything else (`/`, `?`, `#`,
/// `%`, spaces, non-ASCII as UTF-8) is `%XX` (`.` and `..` themselves are
/// refused before).
fn encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            )
            || byte == b'.';
        if keep {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Whether a query parameter name is acceptable: 1–64 printable ASCII
/// characters without `&`, `=`, `#` or spaces.
pub fn valid_query_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '&' | '=' | '#'))
}
