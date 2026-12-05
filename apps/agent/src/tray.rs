//! Native system tray.
//!
//! The tray needs the platform event loop on the main thread (required by
//! macOS and GTK). The agent itself runs on a Tokio runtime in a background
//! thread; state snapshots reach the tray through the event loop proxy, and
//! menu selections go back to the agent as [`TrayCommand`]s.

use deckpilot_core::i18n::{Language, SystemText};
use deckpilot_device::{ConnectionState, DeviceAvailability};
use deckpilot_ipc::{AgentEvent, AgentStatus, LockReason, SecurityState, TrayState};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tracing::{error, warn};
use tray_icon::menu::{
    AboutMetadata, CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::InstanceLock;
use crate::service::{Agent, AgentHandle, AgentOptions, TrayCommand, VERSION};

#[cfg(any(target_os = "linux", test))]
mod presence;

#[derive(Debug)]
enum UserEvent {
    Ready(AgentHandle),
    State(Box<AgentStatus>),
    Menu(MenuEvent),
    /// Whether the tray icon is shown, as checked since (Linux).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Presence(TrayState),
    /// The agent stopped: the process exits with this code
    /// (`crash::Outcome::exit_code`).
    Exit(u8),
}

const OPEN: &str = "open";
const REFRESH: &str = "refresh";
const QUIT: &str = "quit";
const PROFILE_PREFIX: &str = "profile:";

/// Something the process keeps until it exits, then drops (the log
/// writer's guard, which flushes the log). The event loop ends the process
/// without returning, so nothing of `main` is dropped otherwise.
pub type ExitGuard = Box<dyn std::any::Any + Send>;

/// Runs the agent with a tray icon until the user quits or the agent stops.
/// Never returns: the process exits from the event loop, with a non-zero
/// code if the agent failed or panicked (`crash.rs`).
pub fn run(options: AgentOptions, lock: InstanceLock) {
    run_with_plugins(
        options,
        lock,
        crate::plugins::PluginSettings::default(),
        None,
    );
}

/// [`run`] with plugins set up as `plugins` says. `guard` is dropped right
/// before the process exits.
pub fn run_with_plugins(
    options: AgentOptions,
    lock: InstanceLock,
    plugins: crate::plugins::PluginSettings,
    guard: Option<ExitGuard>,
) {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        let mut event_loop = event_loop;
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        run_loop(event_loop, options, lock, plugins, guard);
    }
    #[cfg(not(target_os = "macos"))]
    run_loop(event_loop, options, lock, plugins, guard);
}

fn run_loop(
    event_loop: tao::event_loop::EventLoop<UserEvent>,
    options: AgentOptions,
    lock: InstanceLock,
    plugins: crate::plugins::PluginSettings,
    guard: Option<ExitGuard>,
) {
    let proxy = event_loop.create_proxy();
    let menu_proxy = proxy.clone();
    #[cfg(target_os = "linux")]
    let presence_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event));
    }));
    spawn_agent(options, lock, plugins, proxy);

    let mut tray: Option<TrayIcon> = None;
    // What the tray's menu shows now (`None`: no tray).
    let mut shown: Option<MenuContent> = None;
    let mut handle: Option<AgentHandle> = None;
    // What the agent is told about the tray icon (`AgentStatus.tray`).
    let mut presence: Option<TrayState> = None;
    let mut guard = guard;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                tray = create_tray();
                shown = tray.as_ref().map(|_| menu_content(None));
                let state = initial_presence(tray.is_some());
                #[cfg(target_os = "linux")]
                if tray.is_some() {
                    let proxy = presence_proxy.clone();
                    presence::watch(move |state| {
                        proxy.send_event(UserEvent::Presence(state)).is_ok()
                    });
                }
                report(&mut presence, handle.as_ref(), state);
            }
            Event::UserEvent(UserEvent::Ready(agent)) => {
                if let Some(state) = presence {
                    agent.tray(TrayCommand::Presence(state));
                }
                handle = Some(agent);
            }
            Event::UserEvent(UserEvent::Presence(state)) => {
                if tray.is_some() {
                    report(&mut presence, handle.as_ref(), state);
                }
            }
            Event::UserEvent(UserEvent::State(status)) => {
                if let Some(tray) = &tray {
                    // Every agent event carries a status; the menu is
                    // replaced only when what it shows changed, so a menu
                    // the user is opening is not swapped under the click.
                    if let Some(content) = menu_update(&mut shown, menu_content(Some(&status))) {
                        tray.set_menu(Some(Box::new(build_menu(content))));
                    }
                    let tooltip = match &status.active_profile {
                        Some(profile) => format!("DeckPilot – {}", profile.name),
                        None => "DeckPilot".into(),
                    };
                    let _ = tray.set_tooltip(Some(tooltip));
                }
            }
            Event::UserEvent(UserEvent::Menu(event)) => {
                let command = command_for(event.id.as_ref());
                // A click toggles a profile's check mark by itself: back to
                // what the agent said, until its next status shows the
                // switch (or, if nothing changed, no status follows).
                if let (Some(TrayCommand::SelectProfile(_)), Some(tray), Some(content)) =
                    (&command, &tray, &shown)
                {
                    tray.set_menu(Some(Box::new(build_menu(content))));
                }
                if let (Some(handle), Some(command)) = (&handle, command) {
                    handle.tray(command);
                }
            }
            Event::UserEvent(UserEvent::Exit(code)) => {
                tray.take();
                drop(guard.take());
                *control_flow = ControlFlow::ExitWithCode(i32::from(code));
            }
            _ => {}
        }
    });
}

fn spawn_agent(
    options: AgentOptions,
    lock: InstanceLock,
    plugins: crate::plugins::PluginSettings,
    proxy: EventLoopProxy<UserEvent>,
) {
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                error!(%error, "cannot start the async runtime");
                exit(&proxy, crate::crash::Outcome::Failed);
                return;
            }
        };
        let agent_proxy = proxy.clone();
        let outcome = crate::crash::run_agent(runtime, async move {
            let proxy = agent_proxy;
            // Until the tray reports (right after the event loop starts).
            let agent = Agent::start(options, lock)?
                .with_plugins(plugins)
                .with_tray(TrayState::HostUnknown);
            #[cfg(feature = "test-hooks")]
            crate::crash::testing::arm(&agent.handle());
            let handle = agent.handle();
            let mut events = handle.subscribe();
            let _ = proxy.send_event(UserEvent::Ready(handle.clone()));
            let bridge_proxy = proxy.clone();
            tokio::spawn(async move {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match events.recv().await {
                        Ok(AgentEvent::State { status }) => {
                            let _ = bridge_proxy.send_event(UserEvent::State(status));
                        }
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => break,
                    }
                }
            });
            // Boxed: with Calls the loop's future is large (clippy
            // `large_futures`).
            Box::pin(agent.run(crate::service::shutdown_signal())).await
        });
        // Also after a panic in the agent's main loop (`crash.rs`): the
        // endpoint is closed and the lock released by now, and the tray
        // must not stay with a menu that does nothing.
        exit(&proxy, outcome);
    });
}

/// Ends the process with `outcome`'s exit code: through the event loop,
/// which removes the tray icon and flushes the log first, or at once if the
/// event loop is gone (the last log lines may then be lost).
fn exit(proxy: &EventLoopProxy<UserEvent>, outcome: crate::crash::Outcome) {
    if proxy
        .send_event(UserEvent::Exit(outcome.exit_code()))
        .is_err()
    {
        std::process::exit(i32::from(outcome.exit_code()));
    }
}

fn command_for(id: &str) -> Option<TrayCommand> {
    match id {
        OPEN => Some(TrayCommand::OpenWindow),
        REFRESH => Some(TrayCommand::RefreshDevices),
        QUIT => Some(TrayCommand::Quit),
        _ => id
            .strip_prefix(PROFILE_PREFIX)?
            .parse()
            .ok()
            .map(TrayCommand::SelectProfile),
    }
}

/// Tells the agent (once it runs) whether the tray icon is shown.
fn report(presence: &mut Option<TrayState>, handle: Option<&AgentHandle>, state: TrayState) {
    *presence = Some(state);
    if let Some(handle) = handle {
        handle.tray(TrayCommand::Presence(state));
    }
}

/// What the agent says about a tray icon that was (or was not) just
/// created: on Linux, whether a host shows it is checked next
/// (`presence::watch`); macOS and Windows show every icon they create.
fn initial_presence(created: bool) -> TrayState {
    if !created {
        TrayState::Unavailable
    } else if cfg!(target_os = "linux") {
        TrayState::HostUnknown
    } else {
        TrayState::Shown
    }
}

/// The tray icon, or none: the agent keeps running without one, and the
/// configuration app (or its desktop entry) still opens. On Linux,
/// tray-icon loads libayatana-appindicator3 (or libappindicator3) when the
/// first icon is made and panics if it cannot be loaded: not installed
/// (DeckPilot 0.7.0's packages did not declare it), or not loadable (the
/// system's copy next to an AppImage's older `GLib`). A missing tray must
/// never stop the agent.
fn create_tray() -> Option<TrayIcon> {
    match std::panic::catch_unwind(build_tray) {
        Ok(Ok(icon)) => Some(icon),
        Ok(Err(error)) => {
            error!(%error, "cannot create the tray icon; running without a tray icon");
            None
        }
        Err(panic) => {
            let reason = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_default();
            error!(%reason, "the tray icon is unavailable; running without a tray icon");
            None
        }
    }
}

fn build_tray() -> Result<TrayIcon, String> {
    TrayIconBuilder::new()
        .with_icon(icon()?)
        .with_tooltip("DeckPilot")
        .with_menu(Box::new(build_menu(&menu_content(None))))
        .build()
        .map_err(|e| e.to_string())
}

/// The tray's language: the app's (`setLocale`), English until it said.
fn language(status: Option<&AgentStatus>) -> Language {
    status
        .and_then(|s| s.locale.as_deref())
        .map_or(Language::En, Language::from_tag)
}

/// The labels of the tray menu for `status`, in the app's language.
#[derive(Debug, PartialEq, Eq)]
struct Labels {
    open: &'static str,
    notice: Option<&'static str>,
    profiles: &'static str,
    no_profiles: &'static str,
    project: Option<String>,
    devices: &'static str,
    no_devices: &'static str,
    device_lines: Vec<String>,
    refresh: &'static str,
    about: &'static str,
    quit: &'static str,
}

fn labels(status: Option<&AgentStatus>) -> Labels {
    let l = language(status);
    let security = status.map_or(SecurityState::Locked, |s| s.security);
    let open = match security {
        SecurityState::Unlocked => SystemText::TrayOpen,
        _ => SystemText::TrayOpenToUnlock,
    };
    Labels {
        open: open.text(l),
        notice: security_notice(security, status.and_then(|s| s.lock_reason))
            .map(|text| text.text(l)),
        profiles: SystemText::TrayActiveProfile.text(l),
        no_profiles: SystemText::TrayNoProfiles.text(l),
        // The agent sends no active project while no project context
        // provider is active (the Projects plugin is off): no label then.
        project: status
            .and_then(|s| s.active_project.as_ref())
            .map(|project| {
                deckpilot_core::i18n::format(
                    SystemText::TrayProject,
                    l,
                    &[("key", &project.key.to_string()), ("name", &project.name)],
                )
            }),
        devices: SystemText::TrayDevices.text(l),
        no_devices: SystemText::TrayNoDevices.text(l),
        device_lines: status
            .map(|s| s.devices.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|device| {
                let state = device_state_text(device.state, device.availability);
                format!(
                    "{} ({}) – {}",
                    device.model_name,
                    device.id.serial,
                    state.text(l)
                )
            })
            .collect(),
        refresh: SystemText::TrayRefresh.text(l),
        about: SystemText::TrayAbout.text(l),
        quit: SystemText::TrayQuit.text(l),
    }
}

/// Everything the tray menu shows for a status: equal contents make the
/// same menu.
#[derive(Debug, PartialEq, Eq)]
struct MenuContent {
    labels: Labels,
    /// Whether the profile submenu can be opened (unlocked).
    profiles_enabled: bool,
    /// Each profile's menu id and name, and whether it is the active one.
    profiles: Vec<(String, String, bool)>,
}

fn menu_content(status: Option<&AgentStatus>) -> MenuContent {
    let active = status.and_then(|s| s.active_profile.as_ref()).map(|p| p.id);
    MenuContent {
        labels: labels(status),
        profiles_enabled: status.map_or(SecurityState::Locked, |s| s.security)
            == SecurityState::Unlocked,
        profiles: status
            .map(|s| s.profiles.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|profile| {
                (
                    format!("{PROFILE_PREFIX}{}", profile.id),
                    profile.name.clone(),
                    Some(profile.id) == active,
                )
            })
            .collect(),
    }
}

/// `next` if the menu must be rebuilt for it (it differs from what `shown`
/// says the menu shows; it is then what the menu shows), else `None`.
fn menu_update(shown: &mut Option<MenuContent>, next: MenuContent) -> Option<&MenuContent> {
    if shown.as_ref() == Some(&next) {
        return None;
    }
    *shown = Some(next);
    shown.as_ref()
}

fn build_menu(content: &MenuContent) -> Menu {
    let labels = &content.labels;
    let menu = Menu::new();
    let append = |result: Result<(), tray_icon::menu::Error>| {
        if let Err(error) = result {
            warn!(%error, "cannot build the tray menu");
        }
    };

    append(menu.append(&MenuItem::with_id(OPEN, labels.open, true, None)));
    append(menu.append(&PredefinedMenuItem::separator()));
    if let Some(notice) = labels.notice {
        append(menu.append(&MenuItem::new(notice, false, None)));
        append(menu.append(&PredefinedMenuItem::separator()));
    }

    let profiles = Submenu::new(labels.profiles, content.profiles_enabled);
    if content.profiles.is_empty() {
        append(profiles.append(&MenuItem::new(labels.no_profiles, false, None)));
    }
    for (id, name, active) in &content.profiles {
        let item = CheckMenuItem::with_id(id, name, true, *active, None);
        append(profiles.append(&item));
    }
    append(menu.append(&profiles));

    if let Some(label) = &labels.project {
        append(menu.append(&MenuItem::new(label, false, None)));
    }

    let devices = Submenu::new(labels.devices, true);
    if labels.device_lines.is_empty() {
        append(devices.append(&MenuItem::new(labels.no_devices, false, None)));
    }
    for label in &labels.device_lines {
        append(devices.append(&MenuItem::new(label, false, None)));
    }
    append(menu.append(&devices));
    append(menu.append(&MenuItem::with_id(REFRESH, labels.refresh, true, None)));
    append(menu.append(&PredefinedMenuItem::separator()));

    let about = AboutMetadata {
        name: Some("DeckPilot".into()),
        version: Some(VERSION.into()),
        license: Some("Apache-2.0".into()),
        website: Some("https://github.com/knittingcode/deckpilot".into()),
        ..Default::default()
    };
    append(menu.append(&PredefinedMenuItem::about(Some(labels.about), Some(about))));
    append(menu.append(&MenuItem::with_id(QUIT, labels.quit, true, None)));
    menu
}

/// What the tray says while the configuration cannot be read.
fn security_notice(security: SecurityState, reason: Option<LockReason>) -> Option<SystemText> {
    match (security, reason) {
        (SecurityState::Unlocked, _) => None,
        (SecurityState::Locked, Some(LockReason::KeyUnavailable)) => {
            Some(SystemText::TrayLockedKeyUnavailable)
        }
        (SecurityState::Locked, _) => Some(SystemText::TrayLocked),
        (SecurityState::Uninitialized, _) => Some(SystemText::TraySetUp),
        (SecurityState::LegacyPlaintext, _) => Some(SystemText::TrayEncrypt),
    }
}

/// A 32 x 32 tray icon drawn in code: a rounded key grid with one lit key.
fn icon() -> Result<Icon, String> {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let mut put = |x: u32, y: u32, color: [u8; 4]| {
        let offset = ((y * SIZE + x) * 4) as usize;
        rgba[offset..offset + 4].copy_from_slice(&color);
    };
    for y in 0..SIZE {
        for x in 0..SIZE {
            let corner = |c: u32| !(3..=SIZE - 4).contains(&c);
            if !(corner(x) && corner(y)) {
                put(x, y, [24, 24, 27, 255]);
            }
        }
    }
    for row in 0..3 {
        for column in 0..3 {
            let color = if (row, column) == (1, 1) {
                [56, 189, 248, 255]
            } else {
                [113, 113, 122, 255]
            };
            for y in 0..6 {
                for x in 0..6 {
                    put(5 + column * 8 + x, 5 + row * 8 + y, color);
                }
            }
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).map_err(|e| e.to_string())
}

/// What the tray says about a device: the finer state where the agent
/// knows it (DP-USB-01), else connected or disconnected.
fn device_state_text(
    state: ConnectionState,
    availability: Option<DeviceAvailability>,
) -> SystemText {
    match availability {
        Some(DeviceAvailability::Connected) => SystemText::TrayConnected,
        Some(DeviceAvailability::NotConnected) => SystemText::TrayDisconnected,
        Some(DeviceAvailability::UsbPresentHidUnavailable) => SystemText::TrayUsbWithoutHid,
        Some(DeviceAvailability::PermissionDenied) => SystemText::TrayPermissionDenied,
        Some(DeviceAvailability::Unsupported) => SystemText::TrayUnsupported,
        Some(DeviceAvailability::Busy) => SystemText::TrayBusy,
        Some(DeviceAvailability::CommunicationError) => SystemText::TrayCommunicationError,
        Some(DeviceAvailability::Reconnecting) => SystemText::TrayReconnecting,
        Some(DeviceAvailability::Unknown) => SystemText::TrayUnknownState,
        None => match state {
            ConnectionState::Connected => SystemText::TrayConnected,
            ConnectionState::Disconnected => SystemText::TrayDisconnected,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_states_are_explained() {
        assert_eq!(security_notice(SecurityState::Unlocked, None), None);
        for state in [
            SecurityState::Locked,
            SecurityState::Uninitialized,
            SecurityState::LegacyPlaintext,
        ] {
            assert!(security_notice(state, None).is_some());
            assert!(security_notice(state, Some(LockReason::KeyUnavailable)).is_some());
        }
    }

    fn status(locale: Option<&str>, security: SecurityState) -> AgentStatus {
        let mut status: AgentStatus = serde_json::from_value(serde_json::json!({
            "version": "0.10.0", "protocol": 13, "pid": 1, "startedAt": 0, "dataDir": "/d",
            "logDir": "/l", "endpoint": "e", "backend": "mock", "profiles": [],
            "activeProfile": null, "activeProject": {"id": "00000000-0000-0000-0000-000000000001",
                "key": "DP", "name": "Deck"},
            "devices": [], "brightness": 50, "lastInputAt": null,
        }))
        .unwrap();
        status.security = security;
        status.locale = locale.map(str::to_owned);
        status
    }

    #[test]
    fn the_project_label_is_hidden_while_projects_are_off() {
        let mut off = status(None, SecurityState::Unlocked);
        off.active_project = None;
        assert_eq!(labels(Some(&off)).project, None);
    }

    #[test]
    fn tray_labels_follow_the_apps_language() {
        let en = labels(Some(&status(None, SecurityState::Unlocked)));
        assert_eq!(en.open, "Open DeckPilot");
        assert_eq!(en.quit, "Quit DeckPilot");
        assert_eq!(en.project.as_deref(), Some("Project: DP – Deck"));
        assert_eq!(en.notice, None);
        let pl = labels(Some(&status(Some("pl-PL"), SecurityState::Locked)));
        assert_eq!(pl.open, "Otwórz DeckPilot, aby odblokować…");
        assert_eq!(pl.notice, Some("Zablokowano – akcje są wstrzymane"));
        assert_eq!(pl.profiles, "Aktywny profil");
        assert_eq!(pl.devices, "Podłączone urządzenia");
        assert_eq!(pl.no_devices, "Brak urządzeń");
        assert_eq!(pl.refresh, "Odśwież urządzenia");
        assert_eq!(pl.quit, "Zakończ DeckPilot");
        assert_eq!(pl.project.as_deref(), Some("Projekt: DP – Deck"));
        // Another language: English, as the app shows it.
        assert_eq!(
            labels(Some(&status(Some("de"), SecurityState::Unlocked))).open,
            "Open DeckPilot"
        );
        // Before any status: English, locked.
        assert_eq!(labels(None).open, "Open DeckPilot to Unlock…");
    }

    #[test]
    fn device_lines_say_why_a_device_is_not_usable() {
        let device = |serial: &str, state: &str, availability: Option<&str>| {
            let mut json = serde_json::json!({
                "id": {"model": "elgato.streamdeck.mk2", "serial": serial},
                "modelName": "Stream Deck MK.2", "state": state,
                "layout": {"type": "missing"}, "page": null, "source": "elgato-hid",
            });
            if let Some(availability) = availability {
                json["availability"] = availability.into();
            }
            serde_json::from_value::<deckpilot_ipc::DeviceInfo>(json).unwrap()
        };
        let mut en = status(None, SecurityState::Unlocked);
        en.devices = vec![
            device("A", "connected", Some("connected")),
            device("B", "disconnected", Some("permissionDenied")),
            device("C", "disconnected", Some("usbPresentHidUnavailable")),
            device("D", "disconnected", Some("busy")),
            device("E", "disconnected", Some("reconnecting")),
            // From an agent before device states.
            device("F", "disconnected", None),
        ];
        assert_eq!(
            labels(Some(&en)).device_lines,
            vec![
                "Stream Deck MK.2 (A) – connected",
                "Stream Deck MK.2 (B) – no permission to open it",
                "Stream Deck MK.2 (C) – on USB, not usable – replug it or power-cycle the hub",
                "Stream Deck MK.2 (D) – in use by another program",
                "Stream Deck MK.2 (E) – reconnecting…",
                "Stream Deck MK.2 (F) – disconnected",
            ]
        );
        let mut pl = en.clone();
        pl.locale = Some("pl".into());
        let lines = labels(Some(&pl)).device_lines;
        assert_eq!(
            lines[1],
            "Stream Deck MK.2 (B) – brak uprawnień do otwarcia"
        );
        assert_eq!(
            lines[3],
            "Stream Deck MK.2 (D) – używane przez inny program"
        );
        for availability in [
            DeviceAvailability::Connected,
            DeviceAvailability::NotConnected,
            DeviceAvailability::UsbPresentHidUnavailable,
            DeviceAvailability::PermissionDenied,
            DeviceAvailability::Unsupported,
            DeviceAvailability::Busy,
            DeviceAvailability::CommunicationError,
            DeviceAvailability::Reconnecting,
            DeviceAvailability::Unknown,
        ] {
            let text = device_state_text(ConnectionState::Disconnected, Some(availability));
            assert!(!text.text(Language::En).is_empty() && !text.text(Language::Pl).is_empty());
        }
    }

    #[test]
    fn a_tray_that_could_not_be_made_is_unavailable() {
        assert_eq!(initial_presence(false), TrayState::Unavailable);
        let created = initial_presence(true);
        if cfg!(target_os = "linux") {
            assert_eq!(created, TrayState::HostUnknown);
        } else {
            assert_eq!(created, TrayState::Shown);
        }
    }

    #[test]
    fn the_menu_is_rebuilt_only_when_what_it_shows_changes() {
        let mut shown = Some(menu_content(None));
        // The same as at start: kept.
        assert!(menu_update(&mut shown, menu_content(None)).is_none());
        let mut status = status(None, SecurityState::Unlocked);
        assert!(menu_update(&mut shown, menu_content(Some(&status))).is_some());
        // Fields the menu does not show (brightness, last input) change
        // nothing.
        status.brightness = 80;
        status.last_input_at = Some(12);
        assert!(menu_update(&mut shown, menu_content(Some(&status))).is_none());
        // What it shows does: a lock, the language, a profile.
        status.security = SecurityState::Locked;
        assert!(menu_update(&mut shown, menu_content(Some(&status))).is_some());
        assert!(menu_update(&mut shown, menu_content(Some(&status))).is_none());
        status.locale = Some("pl".into());
        assert!(menu_update(&mut shown, menu_content(Some(&status))).is_some());
        status.profiles = serde_json::from_value(serde_json::json!([{
            "id": "00000000-0000-0000-0000-000000000002", "name": "Work",
        }]))
        .unwrap();
        assert!(menu_update(&mut shown, menu_content(Some(&status))).is_some());
        assert!(menu_update(&mut shown, menu_content(Some(&status))).is_none());
        // No tray yet: always built.
        assert!(menu_update(&mut None, menu_content(None)).is_some());
    }

    #[test]
    fn menu_ids_map_to_commands() {
        assert_eq!(command_for(OPEN), Some(TrayCommand::OpenWindow));
        assert_eq!(command_for(QUIT), Some(TrayCommand::Quit));
        assert_eq!(command_for(REFRESH), Some(TrayCommand::RefreshDevices));
        let id = deckpilot_core::ProfileId::new();
        assert_eq!(
            command_for(&format!("{PROFILE_PREFIX}{id}")),
            Some(TrayCommand::SelectProfile(id))
        );
        assert_eq!(command_for("profile:not-a-uuid"), None);
        assert_eq!(command_for("unknown"), None);
    }
}
