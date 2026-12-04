//! Key effects in the app (`docs/key-effects.md`): the user's effect
//! profiles (through the agent, protocol 28), their preview, the bounds of
//! their parameters, and the effects a device's keys show for the editor's
//! device mirror.
//!
//! - **Profiles** go through the agent, which keeps and checks them
//!   (`listEffectProfiles`, `saveEffectProfile`, `deleteEffectProfile`).
//!   An agent that is not running or predates protocol 28 gets a message
//!   the page shows; a refusal keeps its stable reason
//!   (`invalid.effectProfile…`).
//! - **Previews** ([`preview_key_effect`]) are drawn here with the
//!   device's own timing and compositor (`deckpilot_render`):
//!   `effect_frames` over a sample key for the settings page, or only the
//!   border ([`deckpilot_render::effect_preview::overlay_rgba`]) to lay over
//!   a key image the editor shows.
//! - **The mirror** ([`watch_key_effects`]) watches one page of one device
//!   on a connection of its own, as the key states do: one watch at a
//!   time, replaced by the next, set up again when the agent comes back.
//!   Its events carry the watch's number.

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime, State};

use deckpilot_core::key_effects::spec::bounds;
use deckpilot_core::key_effects::{EffectProfile, EffectProfileEntry, EffectProfileId, EffectSpec};
use deckpilot_core::{LayoutId, PageId};
use deckpilot_device::{DeviceId, Frame};
use deckpilot_ipc::key_effects::{KEY_EFFECTS_PROTOCOL, KeyEffectEntry, REASON_PREFIX};
use deckpilot_ipc::{
    AgentClient, AgentPaths, Capability, ClientError, ClientKind, Request, Response,
};
use deckpilot_render::effect_preview::{
    PREVIEW_FRAME_INTERVAL_MS, PREVIEW_PIXELS, overlay_png, plan, still_overlay,
};

use super::agent::unexpected;
use crate::agent;
use crate::error::{CommandError, CommandResult};
use crate::state::AppState;

/// Event with the effects of the watched page ([`KeyEffectsEvent`]).
pub const KEY_EFFECTS_EVENT: &str = "key-effects";

/// How long to wait before connecting again after the agent went away.
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

/// The sample key the settings preview draws effects over: the device's
/// dark key face.
const SAMPLE_KEY: [u8; 3] = [0x1c, 0x1f, 0x26];

/// The stable reasons of refused profile requests, as `invalid.<reason>`.
fn profile_reason(code: &str) -> &'static str {
    match code {
        "nameTaken" => "effectProfileNameTaken",
        "revision" => "effectProfileRevision",
        "inUse" => "effectProfileInUse",
        "builtin" => "effectProfileBuiltin",
        "limit" => "effectProfileLimit",
        "unknown" => "effectProfileUnknown",
        "nameEmpty" => "effectProfileNameEmpty",
        "nameTooLong" => "effectProfileNameTooLong",
        "nameInvalid" => "effectProfileNameInvalid",
        "noEffects" => "effectProfileNoEffects",
        _ => "effectProfileInvalid",
    }
}

fn agent_error(error: ClientError) -> CommandError {
    match error {
        ClientError::NotRunning => CommandError::invalid(
            "effectsAgentNotRunning",
            "start the DeckPilot agent to manage key effect profiles",
        ),
        ClientError::Unsupported { agent, needs, .. } if needs == KEY_EFFECTS_PROTOCOL => {
            CommandError::invalid_with(
                "effectsAgentTooOld",
                format!(
                    "key effects are not supported by the running agent ({agent}); restart the \
                     agent to use the one of this version"
                ),
                [("agent", agent.into())],
            )
        }
        ClientError::Agent(error)
            if error
                .reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with(REASON_PREFIX)) =>
        {
            let code = error.reason.as_deref().unwrap_or_default();
            let code = code.strip_prefix(REASON_PREFIX).unwrap_or(code);
            // The message names a parameter and its bounds, never a value.
            CommandError::invalid_with(
                profile_reason(code),
                error.message.clone(),
                [("detail", error.message.into())],
            )
        }
        other => other.into(),
    }
}

async fn ask(state: &AppState, request: Request) -> CommandResult<Response> {
    state.store()?;
    agent::request(&state.paths, request)
        .await
        .map_err(agent_error)
}

/// Every key effect profile: the built-in ones, then the user's, each with
/// where it is used.
#[tauri::command]
pub async fn list_effect_profiles(
    state: State<'_, AppState>,
) -> CommandResult<Vec<EffectProfileEntry>> {
    match ask(&state, Request::ListEffectProfiles).await? {
        Response::EffectProfiles { profiles } => Ok(profiles),
        other => Err(unexpected(&other)),
    }
}

/// A profile as the page sends it: without an id for a new one.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileInput {
    #[serde(default)]
    id: Option<EffectProfileId>,
    name: String,
    #[serde(default)]
    running: Option<EffectSpec>,
    #[serde(default)]
    succeeded: Option<EffectSpec>,
    #[serde(default)]
    failed: Option<EffectSpec>,
    #[serde(default)]
    cancelled: Option<EffectSpec>,
}

/// Creates (no id, no revision: a new profile, also a duplicate) or
/// changes (the revision it was edited from) one of the user's profiles.
/// Checked here with the engine's bounds before it is sent, and again by
/// the agent.
#[tauri::command]
pub async fn save_effect_profile(
    state: State<'_, AppState>,
    profile: ProfileInput,
    expected_revision: Option<u32>,
) -> CommandResult<EffectProfileEntry> {
    let profile = EffectProfile {
        id: profile.id.unwrap_or_else(EffectProfileId::new_custom),
        name: profile.name,
        running: profile.running,
        succeeded: profile.succeeded,
        failed: profile.failed,
        cancelled: profile.cancelled,
    };
    if let Err(error) = profile.validate() {
        return Err(CommandError::invalid_with(
            profile_reason(error.code()),
            error.to_string(),
            [("detail", error.to_string().into())],
        ));
    }
    let request = Request::SaveEffectProfile {
        profile: Box::new(profile),
        expected_revision,
    };
    match ask(&state, request).await? {
        Response::EffectProfile { profile } => Ok(*profile),
        other => Err(unexpected(&other)),
    }
}

/// Deletes one of the user's profiles; refused while something uses it.
#[tauri::command]
pub async fn delete_effect_profile(
    state: State<'_, AppState>,
    id: EffectProfileId,
) -> CommandResult<()> {
    match ask(&state, Request::DeleteEffectProfile { id }).await? {
        Response::Ok => Ok(()),
        other => Err(unexpected(&other)),
    }
}

/// The bounds of every effect parameter, the engine's own
/// (`deckpilot_core::key_effects::spec::bounds`): the page's fields use
/// them, so a value out of range cannot be entered.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectLimits {
    opacity: [u8; 2],
    min_max_opacity: u8,
    cycle_ms: [u32; 2],
    thickness: [u8; 2],
    flash_thickness: [u8; 2],
    radius: [u8; 2],
    pulse_timeout_ms: [u32; 2],
    flash_count: [u8; 2],
    flash_phase_ms: [u32; 2],
    flash_total_ms: u32,
    hold_ms: [u32; 2],
    solid_duration_ms: [u32; 2],
    name_chars: usize,
}

fn range<T: Copy>(range: &std::ops::RangeInclusive<T>) -> [T; 2] {
    [*range.start(), *range.end()]
}

#[tauri::command]
pub fn key_effect_limits() -> EffectLimits {
    EffectLimits {
        opacity: range(&bounds::OPACITY),
        min_max_opacity: bounds::MIN_MAX_OPACITY,
        cycle_ms: range(&bounds::CYCLE_MS),
        thickness: range(&bounds::THICKNESS),
        flash_thickness: range(&bounds::FLASH_THICKNESS),
        radius: range(&bounds::RADIUS),
        pulse_timeout_ms: range(&bounds::PULSE_TIMEOUT_MS),
        flash_count: range(&bounds::FLASH_COUNT),
        flash_phase_ms: range(&bounds::FLASH_PHASE_MS),
        flash_total_ms: bounds::FLASH_TOTAL_MS,
        hold_ms: range(&bounds::HOLD_MS),
        solid_duration_ms: range(&bounds::SOLID_DURATION_MS),
        name_chars: deckpilot_core::key_effects::profile::MAX_PROFILE_NAME,
    }
}

/// One frame of a preview: a PNG data URL and how long it shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewFrame {
    image: String,
    duration_ms: u64,
}

/// What [`preview_key_effect`] draws.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyEffectPreview {
    /// From the start; a finished effect ends with the plain key (or a
    /// transparent overlay) shown for 0 ms.
    frames: Vec<PreviewFrame>,
    /// The frames repeat (a pulse's cycle) until the effect ends.
    looping: bool,
    /// When the effect ends by itself, if it does.
    duration_ms: Option<u64>,
    /// The one frame shown when motion is reduced.
    still: String,
}

fn data_url(png: Option<Vec<u8>>) -> CommandResult<String> {
    png.map(|png| deckpilot_core::IconData::new(png).data_url())
        .ok_or(CommandError::invalid(
            "keyImageEncoding",
            "the key image could not be encoded",
        ))
}

/// The frames of `spec` as the device shows them, `keyPixels` wide (72 by
/// default): over a sample key, or with `overlay` only the border, to lay
/// over a key image. The same timing (`timeline`, the device's 100 ms pulse
/// interval) and drawing (`compose`) as the device; at most
/// [`deckpilot_render::effect_preview::MAX_PREVIEW_MS`] of it. Drawn on a
/// blocking thread: never on the main thread, and never holding up the
/// async runtime (a slow pulse is up to 100 composed and encoded frames).
#[tauri::command]
pub async fn preview_key_effect(
    spec: EffectSpec,
    key_pixels: Option<u32>,
    overlay: Option<bool>,
) -> CommandResult<KeyEffectPreview> {
    tauri::async_runtime::spawn_blocking(move || draw_preview(&spec, key_pixels, overlay))
        .await
        .map_err(|_| CommandError::invalid("keyImageEncoding", "the preview could not be drawn"))?
}

/// The frames of [`preview_key_effect`].
fn draw_preview(
    spec: &EffectSpec,
    key_pixels: Option<u32>,
    overlay: Option<bool>,
) -> CommandResult<KeyEffectPreview> {
    let spec = *spec;
    if let Err(error) = spec.validate() {
        return Err(CommandError::invalid_with(
            "effectProfileInvalid",
            error.to_string(),
            [("detail", error.to_string().into())],
        ));
    }
    let size = key_pixels
        .unwrap_or(72)
        .clamp(*PREVIEW_PIXELS.start(), *PREVIEW_PIXELS.end());
    let plan = plan(&spec);
    let still = still_overlay(&spec);
    let (frames, still) = if overlay.unwrap_or(false) {
        let frames = deckpilot_core::key_effects::timeline(
            &spec,
            PREVIEW_FRAME_INTERVAL_MS,
            plan.horizon_ms,
        )
        .into_iter()
        .map(|(shown, duration_ms)| {
            Ok(PreviewFrame {
                image: data_url(overlay_png(size, size, shown.as_ref()))?,
                duration_ms,
            })
        })
        .collect::<CommandResult<Vec<_>>>()?;
        (frames, data_url(overlay_png(size, size, still.as_ref()))?)
    } else {
        let base = Frame::filled(size, size, SAMPLE_KEY);
        let frames = deckpilot_render::effect_frames(
            &base,
            &spec,
            PREVIEW_FRAME_INTERVAL_MS,
            plan.horizon_ms,
        )
        .into_iter()
        .map(|(frame, duration_ms)| {
            Ok(PreviewFrame {
                image: data_url(deckpilot_render::frame_png(&frame))?,
                duration_ms,
            })
        })
        .collect::<CommandResult<Vec<_>>>()?;
        let still = still.map_or_else(|| base.clone(), |o| deckpilot_render::compose(&base, &o));
        (frames, data_url(deckpilot_render::frame_png(&still))?)
    };
    Ok(KeyEffectPreview {
        frames,
        looping: plan.looping,
        duration_ms: plan.duration_ms,
        still,
    })
}

/// What the mirror learns about the watched page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum KeyEffectsUpdate {
    /// The effect on each key of the page now.
    Effects { effects: Vec<KeyEffectEntry> },
    /// The agent is not running or went away: no effects are known.
    Disconnected,
    /// The agent predates key effects (protocol 28).
    Unsupported,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyEffectsEvent {
    /// The watch it belongs to, from [`watch_key_effects`].
    pub watch: u64,
    #[serde(flatten)]
    pub update: KeyEffectsUpdate,
}

/// Watches the effects on the keys of `page_id` of `layout_id` on
/// `device`, replacing the previous watch; no device stops watching.
/// Returns the watch's number, which its events carry.
#[tauri::command]
pub fn watch_key_effects<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    device: Option<DeviceId>,
    layout_id: Option<LayoutId>,
    page_id: Option<PageId>,
) -> u64 {
    let number = state.effect_watch.replace();
    let (Some(device), Some(layout), Some(page)) = (device, layout_id, page_id) else {
        return number;
    };
    let paths = state.paths.clone();
    let task = tauri::async_runtime::spawn(async move {
        let emit = |update: KeyEffectsUpdate| {
            let _ = app.emit(
                KEY_EFFECTS_EVENT,
                KeyEffectsEvent {
                    watch: number,
                    update,
                },
            );
        };
        loop {
            match forward(&paths, &device, layout, page, &emit).await {
                Ok(()) => return,
                Err(_) => emit(KeyEffectsUpdate::Disconnected),
            }
            tokio::time::sleep(RECONNECT_DELAY).await;
        }
    });
    state.effect_watch.start(number, task);
    number
}

/// Watches on a connection of its own until it fails; `Ok` when the agent
/// cannot watch at all.
async fn forward(
    paths: &AgentPaths,
    device: &DeviceId,
    layout: LayoutId,
    page: PageId,
    emit: &impl Fn(KeyEffectsUpdate),
) -> Result<(), ClientError> {
    let mut client = AgentClient::connect(paths, ClientKind::Desktop).await?;
    if !client.supports(Capability::KeyEffects) {
        emit(KeyEffectsUpdate::Unsupported);
        return Ok(());
    }
    let effects = client
        .watch_key_effects(device.clone(), layout, page)
        .await?;
    emit(KeyEffectsUpdate::Effects { effects });
    loop {
        let update = client.next_key_effects().await?;
        // A late message of an earlier watch of this connection is not
        // this page's.
        if update.device == *device && update.layout == layout && update.page == page {
            emit(KeyEffectsUpdate::Effects {
                effects: update.effects,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_ipc::{ErrorCode, IpcError};

    use super::*;

    #[test]
    fn refusals_keep_their_reason() {
        let refused = |reason: &str| {
            ClientError::Agent(
                IpcError::new(
                    ErrorCode::InvalidRequest,
                    "the effect profile is used in 2 place(s)",
                )
                .with_reason(reason),
            )
        };
        let json = serde_json::to_value(agent_error(refused("effectProfile.inUse"))).unwrap();
        assert_eq!(json["code"], "invalid.effectProfileInUse");
        let json = serde_json::to_value(agent_error(refused("effectProfile.whatever"))).unwrap();
        assert_eq!(json["code"], "invalid.effectProfileInvalid");
        let json = serde_json::to_value(agent_error(ClientError::NotRunning)).unwrap();
        assert_eq!(json["code"], "invalid.effectsAgentNotRunning");
        let json = serde_json::to_value(agent_error(ClientError::Unsupported {
            request: "listEffectProfiles".into(),
            needs: 28,
            protocol: 27,
            agent: "0.21.0".into(),
        }))
        .unwrap();
        assert_eq!(json["code"], "invalid.effectsAgentTooOld");
    }

    #[test]
    fn the_limits_are_the_engine_s() {
        let limits = serde_json::to_value(key_effect_limits()).unwrap();
        assert_eq!(limits["cycleMs"], serde_json::json!([400, 10_000]));
        assert_eq!(limits["flashCount"], serde_json::json!([1, 10]));
        assert_eq!(limits["flashThickness"], serde_json::json!([1, 36]));
        assert_eq!(limits["flashTotalMs"], 20_000);
        assert_eq!(limits["nameChars"], 60);
    }

    #[test]
    fn previews_are_the_device_s_frames() {
        let flash = EffectSpec::flash(deckpilot_core::key_effects::SUCCESS_GREEN, 5);
        let preview = draw_preview(&flash, Some(72), None).unwrap();
        assert!(!preview.looping);
        assert_eq!(preview.duration_ms, Some(1_200));
        // 5 on, 5 off, the end.
        assert_eq!(preview.frames.len(), 11);
        assert!(
            preview.frames[0]
                .image
                .starts_with("data:image/png;base64,")
        );
        let pulse = EffectSpec::pulse(deckpilot_core::key_effects::RUNNING_YELLOW);
        let preview = draw_preview(&pulse, Some(4_000), Some(true)).unwrap();
        assert!(preview.looping);
        let shown: u64 = preview.frames.iter().map(|f| f.duration_ms).sum();
        assert_eq!(shown, 1_400, "one cycle");
        assert!(
            preview.frames.iter().all(|f| f.duration_ms >= 100),
            "the device's interval"
        );
        // Out of the engine's bounds: refused.
        let bad = EffectSpec::flash(deckpilot_core::key_effects::SUCCESS_GREEN, 11);
        assert!(draw_preview(&bad, None, None).is_err());
    }
}
