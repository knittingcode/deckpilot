//! A key's one textual id, and its one parser (`docs/variables.md` §2.10).
//!
//! `dk1:<model>#<serial>/<layout>/<page>/<kind>-<index>`:
//!
//! - `<model>` and `<serial>` are the device's, with `%`, `/` and control
//!   characters written as `%XX` (each UTF-8 byte, upper-case hex), and in
//!   the model also `#`, so the first `#` always ends the model. A serial
//!   may hold `#`;
//! - `<layout>` and `<page>` are ids;
//! - `<kind>` is `key`, `encoder` or `touchZone`, `<index>` its decimal
//!   index among the controls of that kind.
//!
//! It is what `workflow.trigger.key.id` gives a workflow, what Set and Clear
//! Key Effect take as a Key id, and what a plugin names in a
//! `{"key": "<id>"}` target; the effects registry's [`KeyRef`] reads and
//! writes the same text. Users never type it, and the prefix versions it.
//!
//! **Canonical.** [`parse_key_id`] accepts a text only if [`key_id`] writes
//! exactly that text back for the key it names: no lower-case or needless
//! escapes, no bare `%`, no leading zeros or signs, no upper-case ids. So a
//! key has one id and an id names one key: no text can be read as two keys
//! (as `%2F` in a serial once could be, when the effects registry had an
//! unescaped form of its own; that form was never released and is not
//! read).
//!
//! [`KeyRef`]: crate::key_effects::KeyRef

use std::fmt::Write as _;

use deckpilot_device::{ControlId, DeviceId, DeviceModelId};

use crate::key_effects::KeyAnchor;

/// The prefix of every key id, versioned so the format can change without
/// misreading older ids.
pub const KEY_ID_PREFIX: &str = "dk1:";

/// Longest key id read back, in bytes. A plugin's target is held to the
/// same length (`deckpilot_plugin_abi::key_effects::MAX_KEY_ID`).
pub const MAX_KEY_ID: usize = 256;

/// The id of the key `anchor` names.
pub fn key_id(anchor: &KeyAnchor) -> String {
    let mut out = String::from(KEY_ID_PREFIX);
    escape(&mut out, anchor.device.model.as_str(), Part::Model);
    out.push('#');
    escape(&mut out, &anchor.device.serial, Part::Serial);
    let (kind, index) = control_parts(anchor.control);
    // Writing to a String cannot fail.
    let _ = write!(out, "/{}/{}/{kind}-{index}", anchor.layout, anchor.page);
    out
}

/// The key a [`key_id`] names; `None` for any other text, including a
/// non-canonical spelling of a valid id.
pub fn parse_key_id(text: &str) -> Option<KeyAnchor> {
    if text.len() > MAX_KEY_ID {
        return None;
    }
    let rest = text.strip_prefix(KEY_ID_PREFIX)?;
    let mut parts = rest.split('/');
    let (device, layout, page, control) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (model, serial) = device.split_once('#')?;
    let model = unescape(model)?;
    if model.is_empty() {
        return None;
    }
    let (kind, index) = control.split_once('-')?;
    let control = match kind {
        "key" => ControlId::Key {
            index: index.parse().ok()?,
        },
        "encoder" => ControlId::Encoder {
            index: index.parse().ok()?,
        },
        "touchZone" => ControlId::TouchZone {
            index: index.parse().ok()?,
        },
        _ => return None,
    };
    let anchor = KeyAnchor {
        device: DeviceId {
            model: DeviceModelId::new(model),
            serial: unescape(serial)?,
        },
        layout: layout.parse().ok()?,
        page: page.parse().ok()?,
        control,
    };
    // Only the one spelling `key_id` writes: this is what makes the format
    // a bijection (and refuses raw control characters, a `#` in the model,
    // lower-case escapes and ids, `+1`, `01`, …).
    (key_id(&anchor) == text).then_some(anchor)
}

/// A control's kind and index as a key id writes them.
pub(crate) fn control_parts(control: ControlId) -> (&'static str, u16) {
    match control {
        ControlId::Key { index } => ("key", index),
        ControlId::Encoder { index } => ("encoder", u16::from(index)),
        ControlId::TouchZone { index } => ("touchZone", u16::from(index)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Model,
    Serial,
}

fn escape(out: &mut String, text: &str, part: Part) {
    for c in text.chars() {
        let escaped = matches!(c, '%' | '/') || c.is_control() || (part == Part::Model && c == '#');
        if escaped {
            let mut buf = [0u8; 4];
            for byte in c.encode_utf8(&mut buf).bytes() {
                let _ = write!(out, "%{byte:02X}");
            }
        } else {
            out.push(c);
        }
    }
}

/// `%XX` sequences decoded; `None` for a malformed escape or bytes that are
/// not UTF-8. Whether the spelling was canonical is checked by the caller.
fn unescape(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let digit = |b: u8| char::from(b).to_digit(16);
            out.push(u8::try_from(digit(hex[0])? * 16 + digit(hex[1])?).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LayoutId, PageId};

    fn anchor(serial: &str, control: ControlId) -> KeyAnchor {
        KeyAnchor {
            device: DeviceId {
                model: DeviceModelId::new("elgato.streamdeck.mk2"),
                serial: serial.into(),
            },
            layout: LayoutId::new(),
            page: PageId::new(),
            control,
        }
    }

    const CONTROLS: [ControlId; 6] = [
        ControlId::Key { index: 0 },
        ControlId::Key { index: 65_535 },
        ControlId::Encoder { index: 0 },
        ControlId::Encoder { index: 255 },
        ControlId::TouchZone { index: 0 },
        ControlId::TouchZone { index: 255 },
    ];

    const SERIALS: [&str; 12] = [
        "CL12K1A00042",
        "",
        "A/B",
        "100%",
        "%2F",
        "%252F",
        "a%2Fb/c%25d",
        "#1#2",
        "Zażółć/゚ク🎛",
        "tab\there",
        "\u{85}next",
        "//%%##",
    ];

    #[test]
    fn every_key_round_trips() {
        for serial in SERIALS {
            for control in CONTROLS {
                let anchor = anchor(serial, control);
                let id = key_id(&anchor);
                assert!(id.starts_with(KEY_ID_PREFIX), "{id}");
                assert_eq!(id.matches('/').count(), 3, "{id}");
                assert!(!id.chars().any(char::is_control), "{id}");
                assert_eq!(parse_key_id(&id).as_ref(), Some(&anchor), "{serial:?}");
            }
        }
    }

    #[test]
    fn the_written_form() {
        let a = anchor("A/B%1#x", ControlId::TouchZone { index: 3 });
        assert_eq!(
            key_id(&a),
            format!(
                "dk1:elgato.streamdeck.mk2#A%2FB%251#x/{}/{}/touchZone-3",
                a.layout, a.page
            )
        );
        let b = anchor("S", ControlId::Encoder { index: 2 });
        assert!(key_id(&b).ends_with("/encoder-2"));
        let c = anchor("S", ControlId::Key { index: 14 });
        assert!(key_id(&c).ends_with("/key-14"));
        // A `#` in the model is escaped, so the model always ends at the
        // first `#`.
        let mut d = anchor("s", ControlId::Key { index: 1 });
        d.device.model = DeviceModelId::new("odd#model/x");
        assert!(key_id(&d).starts_with("dk1:odd%23model%2Fx#s/"));
        assert_eq!(parse_key_id(&key_id(&d)), Some(d));
    }

    /// A serial written `%2F` and one with a real `/` are two different
    /// ids, and no text names both: the ambiguity of the former
    /// unescaped registry form (where `dk1:m#a%2Fb/…` could be the serial
    /// `a%2Fb` or `a/b`) cannot happen.
    #[test]
    fn a_text_names_one_key_only() {
        let slash = anchor("a/b", ControlId::Key { index: 1 });
        let literal = KeyAnchor {
            device: DeviceId {
                serial: "a%2Fb".into(),
                ..slash.device.clone()
            },
            ..slash.clone()
        };
        let (slash_id, literal_id) = (key_id(&slash), key_id(&literal));
        assert_ne!(slash_id, literal_id);
        assert!(slash_id.contains("#a%2Fb/"), "{slash_id}");
        assert!(literal_id.contains("#a%252Fb/"), "{literal_id}");
        assert_eq!(parse_key_id(&slash_id), Some(slash.clone()));
        assert_eq!(parse_key_id(&literal_id), Some(literal));
        // The former registry spelling of the slash serial (unescaped) has
        // five segments and is refused outright.
        let unescaped = format!(
            "dk1:elgato.streamdeck.mk2#a/b/{}/{}/key-1",
            slash.layout, slash.page
        );
        assert_eq!(parse_key_id(&unescaped), None);
        // So is its `touch` kind.
        let touch = slash_id.replace("/key-1", "/touch-1");
        assert_eq!(parse_key_id(&touch), None);
    }

    #[test]
    fn anything_else_is_refused() {
        let a = anchor("A/B", ControlId::Key { index: 7 });
        let id = key_id(&a);
        let (l, p) = (a.layout, a.page);
        let refused = [
            String::new(),
            "dk1:".into(),
            "dk1:a#b".into(),
            "key 3".into(),
            "{{ workflow.trigger.key.id }}".into(),
            id.replacen("dk1:", "dk2:", 1),
            id.replacen("dk1:", "DK1:", 1),
            id.replace("key-7", "key-x"),
            id.replace("key-7", "key-"),
            id.replace("key-7", "key7"),
            id.replace("key-7", "dial-7"),
            id.replace("key-7", "key-70000"),
            id.replace("key-7", "key-07"),
            id.replace("key-7", "key-+7"),
            id.replace("key-7", "touch-7"),
            id.replace("key-7", "encoder-256"),
            format!("{id}/x"),
            format!("{id}\n"),
            format!(" {id}"),
            // Escapes: lower-case, needless, bare, truncated, not UTF-8.
            id.replace("A%2FB", "A%2fB"),
            id.replace("A%2FB", "%41%2FB"),
            id.replace("A%2FB", "A%B"),
            id.replace("A%2FB", "A%2"),
            id.replace("A%2FB", "A%FF"),
            // A raw control character where it would be escaped.
            id.replace("A%2FB", "A\tB"),
            // No model, no `#`.
            format!("dk1:#s/{l}/{p}/key-1"),
            format!("dk1:model/{l}/{p}/key-1"),
            format!("dk1:m#s/not-a-uuid/{p}/key-1"),
            format!("dk1:m#s/{l}/{}/key-1", p.to_string().to_uppercase()),
            format!("dk1:m#{}/{l}/{p}/key-1", "x".repeat(MAX_KEY_ID)),
        ];
        for text in &refused {
            assert_eq!(parse_key_id(text), None, "{text:?}");
        }
    }
}
