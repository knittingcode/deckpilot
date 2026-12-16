//! TEST FIXTURE, never shipped: a stand-in for the Scripts plugin
//! (`deckpilot.scripts` 0.1.1, the bundled release) for the agent's plugin
//! API 1.14 compatibility tests (`apps/agent/tests/plugins_scripts.rs`),
//! written before Scripts 0.1.0 was released and bundled. It has no JavaScript runtime: a
//! script's source is the list of Scripts host bridge requests to send,
//! verbatim (`docs/scripts-bridge.md`), so the tests decide exactly what
//! reaches the agent.
//!
//! * `run {script, inputs?}`: `script.load` as the plugin sends it (a
//!   refusal fails the run with its script code, `scriptNeedsReview` →
//!   `script-needs-review`), then the source, a JSON object:
//!   `{"calls": [<request>, …], "repeat": {"request": <request>, "times": n,
//!   "until": "limit"?}}`. Each of `calls` is sent once, in order; then
//!   `repeat`'s request up to `times` times, stopping at the first error,
//!   or with `until: "limit"` at the first reply of a spent budget (the
//!   script code `limit`; a rate-limited reply goes on). A string
//!   `"$confirmation"` in a request is the confirmation token the latest
//!   refusal offered (`needsConfirmation`). The
//!   output `result` is `{"loaded": <script.load's value>, "replies":
//!   [<reply>, …], "repeated": n, "last": <reply>}`, each reply the
//!   host's JSON (`{"ok": …}` or `{"error": …}`).
//! * `check {source}`: `ok`; no bridge op.
//!
//! Its definition is the plugin's (`official/scripts/src/lib.rs` of
//! knittingcode/deckpilot-plugins); the tests stage it with the files
//! DeckPilot's privileged policy reviewed for 0.1.1 (its contract).
#![deny(unsafe_code)]

use deckpilot_plugin_sdk::prelude::*;
use serde_json::{Value, json};

/// The plugin's definition; must equal the reviewed `manifest.json`.
pub fn plugin() -> Plugin {
    Plugin::new("deckpilot.scripts", "0.1.1")
        .action(
            Action::new("run", run)
                .param(Param::text("script").required().max_length(64))
                .param(Param::text("inputs").max_length(64 * 1024)),
        )
        .action(
            Action::new("check", check)
                .param(Param::text("source").required().max_length(256 * 1024)),
        )
}

deckpilot_plugin_sdk::plugin!(plugin);

/// Sends one request and returns the host's reply as JSON.
fn send(request: &Value) -> Value {
    let bytes = serde_json::to_vec(request).unwrap_or_default();
    deckpilot_plugin_guest::__rt::host_call_bytes(&bytes)
        .and_then(|reply| serde_json::from_slice(&reply).ok())
        .unwrap_or_else(|| json!({"error": {"code": "unavailable", "message": "no host"}}))
}

/// `request` with every string "$confirmation" replaced by `token`.
fn with_token(request: Value, token: Option<&str>) -> Value {
    match request {
        Value::String(s) if s == "$confirmation" => {
            Value::String(token.unwrap_or_default().to_owned())
        }
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|v| with_token(v, token)).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, with_token(v, token)))
                .collect(),
        ),
        other => other,
    }
}

fn is_error(reply: &Value) -> bool {
    reply.get("error").is_some()
}

/// `notGranted` → `not-granted`, as the plugin names a script's code.
fn outcome_code(code: &str) -> String {
    let mut out = String::new();
    for c in code.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn run(_ctx: &mut Context<'_>, args: &Args<'_>) -> ActionResult {
    let script: String = args.get("script")?;
    let loaded = send(&json!({"op": "script.load", "args": {"script": script}}));
    if let Some(error) = loaded.get("error") {
        let code = error
            .pointer("/script/code")
            .or_else(|| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("failed");
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return Err(PluginError::new(outcome_code(code), message));
    }
    let loaded = loaded.get("ok").cloned().unwrap_or(Value::Null);
    let program: Value = loaded
        .get("source")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str(s).ok())
        .ok_or_else(|| PluginError::new("invalid-parameters", "the source is not JSON"))?;
    // The confirmation token of the latest refusal that offered one,
    // for a later request's "$confirmation".
    let mut token: Option<String> = None;
    let mut replies = Vec::new();
    for call in program
        .get("calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let reply = send(&with_token(call.clone(), token.as_deref()));
        if let Some(offered) = reply
            .pointer("/error/script/confirmation/token")
            .and_then(Value::as_str)
        {
            token = Some(offered.to_owned());
        }
        replies.push(reply);
    }
    let mut repeated = 0_u64;
    let mut last = Value::Null;
    if let Some(repeat) = program.get("repeat") {
        let times = repeat.get("times").and_then(Value::as_u64).unwrap_or(0);
        let request = repeat.get("request").cloned().unwrap_or(Value::Null);
        let until_limit = repeat.get("until").and_then(Value::as_str) == Some("limit");
        while repeated < times {
            last = send(&request);
            repeated += 1;
            let stop = if until_limit {
                last.pointer("/error/script/code").and_then(Value::as_str) == Some("limit")
            } else {
                is_error(&last)
            };
            if stop {
                break;
            }
        }
    }
    let result = json!({
        "loaded": loaded,
        "replies": replies,
        "repeated": repeated,
        "last": last,
    });
    Ok(Output::message("ran").with("result", result.to_string()))
}

fn check(_ctx: &mut Context<'_>, _args: &Args<'_>) -> ActionResult {
    Ok(Output::message("no syntax errors"))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// The manifest DeckPilot's privileged policy reviewed for 0.1.0 and its
    /// dependency-only rebuild 0.1.1, the bundled release's (the contract).
    const MANIFEST: &str = include_str!("../../../contracts/deckpilot.scripts/manifest.json");

    /// The same actions and parameter keys as the reviewed manifest (the
    /// host checks the actions; the kinds the SDK has no type for, `script`
    /// among them, are the plugin's own text, as in the plugin).
    #[test]
    fn definition_has_the_reviewed_actions_and_parameters() {
        plugin().validate().unwrap();
        let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
        let descriptor = serde_json::to_value(plugin().descriptor()).unwrap();
        assert_eq!(manifest["id"], "deckpilot.scripts");
        assert_eq!(manifest["version"], "0.1.1");
        let keys = |actions: &Value, field: &str| -> Vec<(String, Vec<String>)> {
            actions
                .as_array()
                .unwrap()
                .iter()
                .map(|a| {
                    let params = a[field]
                        .as_array()
                        .map(|ps| {
                            ps.iter()
                                .map(|p| p["key"].as_str().unwrap().to_owned())
                                .collect()
                        })
                        .unwrap_or_default();
                    (a["id"].as_str().unwrap().to_owned(), params)
                })
                .collect()
        };
        assert_eq!(
            keys(&descriptor["actions"], "params"),
            keys(&manifest["contributes"]["actions"], "parameters")
        );
    }

    #[test]
    fn a_token_fills_its_placeholder() {
        let request =
            serde_json::json!({"op": "script.confirm", "args": {"token": "$confirmation"}});
        assert_eq!(
            with_token(request, Some("ab12")),
            serde_json::json!({"op": "script.confirm", "args": {"token": "ab12"}})
        );
    }

    #[test]
    fn codes_are_the_plugin_s() {
        assert_eq!(outcome_code("scriptNeedsReview"), "script-needs-review");
        assert_eq!(outcome_code("notGranted"), "not-granted");
    }
}
