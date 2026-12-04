//! The keys actions put effects on: the key that started the run
//! ([`trigger_anchor`]) and keys named by text ([`parse_key`]).

use super::registry::{EffectRefusal, KeyAnchor, KeyRef};
use crate::{TriggerContext, TriggerKey};

/// The key `key` names, where it was when it was pressed.
pub fn anchor_of(key: &TriggerKey) -> KeyAnchor {
    KeyAnchor {
        device: key.device.clone(),
        layout: key.layout,
        page: key.page,
        control: key.control,
    }
}

/// The key that started the run `trigger` describes, if a key did.
pub fn trigger_anchor(trigger: Option<&TriggerContext>) -> Option<KeyAnchor> {
    trigger.and_then(|t| t.key.as_ref()).map(anchor_of)
}

/// The key `text` names: a key id as `workflow.trigger.key.id` gives it
/// ([`TriggerKey::key_id`]), or a [`KeyRef`]'s text. Anything else is
/// refused (`effect-invalid`), never guessed.
pub fn parse_key(text: &str) -> Result<KeyAnchor, EffectRefusal> {
    let text = text.trim();
    if let Some((device, layout, page, control)) = TriggerKey::parse_key_id(text) {
        return Ok(KeyAnchor {
            device,
            layout,
            page,
            control,
        });
    }
    text.parse::<KeyRef>().map(|key| key.anchor().clone())
}

#[cfg(test)]
mod tests {
    use deckpilot_device::{ControlId, DeviceId, DeviceModelId};

    use super::*;
    use crate::{LayoutId, PageId, ProfileId};

    fn key(control: ControlId) -> TriggerKey {
        TriggerKey {
            device: DeviceId {
                model: DeviceModelId::new("elgato-mk2"),
                serial: "A/B%1".into(),
            },
            control,
            profile: ProfileId::new(),
            layout: LayoutId::new(),
            page: PageId::new(),
            gesture: None,
        }
    }

    #[test]
    fn a_trigger_key_id_names_the_same_key_back() {
        for control in [
            ControlId::Key { index: 7 },
            ControlId::Encoder { index: 2 },
            ControlId::TouchZone { index: 1 },
        ] {
            let key = key(control);
            assert_eq!(parse_key(&key.key_id()).unwrap(), anchor_of(&key));
            // A KeyRef's own text too.
            let plain = TriggerKey {
                device: DeviceId {
                    model: DeviceModelId::new("elgato-mk2"),
                    serial: "S1".into(),
                },
                ..key.clone()
            };
            let anchor = anchor_of(&plain);
            assert_eq!(parse_key(&anchor.key_ref().to_string()).unwrap(), anchor);
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for text in ["", "key 3", "dk1:", "dk1:a#b/x/y/key-1", "{{ x }}"] {
            assert_eq!(parse_key(text), Err(EffectRefusal::InvalidTarget), "{text}");
        }
    }

    #[test]
    fn only_a_key_trigger_has_an_anchor() {
        assert_eq!(trigger_anchor(None), None);
        let none = TriggerContext::without_key(crate::TriggerType::Schedule);
        assert_eq!(trigger_anchor(Some(&none)), None);
        let k = key(ControlId::Key { index: 3 });
        let pressed = TriggerContext::from_key(crate::RunOrigin::Key, k.clone());
        assert_eq!(trigger_anchor(Some(&pressed)), Some(anchor_of(&k)));
    }
}
