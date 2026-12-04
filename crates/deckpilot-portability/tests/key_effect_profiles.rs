//! Key effect profiles in exports (payload version 10): the user's profiles
//! the exported configuration uses travel with it, built-in ones never do,
//! an export without them keeps its version, and an import adds them
//! without replacing a local one. Fixture data only.

use deckpilot_core::key_effects::{
    EffectProfile, EffectProfileId, EffectSpec, FAILURE_RED, RUNNING_YELLOW, SUCCESS_GREEN,
};
use deckpilot_core::{
    ActionInstance, ActionInstanceId, ActionParameters, ActionTypeId, Os, ParameterValue, Profile,
};
use deckpilot_device::ModelCatalog;
use deckpilot_portability::import::{ConflictResolution, validate};
use deckpilot_portability::payload::{self, ExportOptions, Payload};
use deckpilot_portability::{
    ImportMode, ImportOptions, PAYLOAD_VERSION, PAYLOAD_VERSION_WITH_WORKDAY_RULES,
    PortabilityError, plan,
};
use deckpilot_storage::crypto::{KdfParams, Password};
use deckpilot_storage::{ConfigStore, SqliteStore};

const OPTIONS: ExportOptions = ExportOptions {
    module_settings: false,
    app_settings: false,
};

fn modules() -> deckpilot_core::ModuleRegistry {
    deckpilot_modules::builtin(Os::Linux)
}

fn custom(name: &str) -> EffectProfile {
    EffectProfile {
        id: EffectProfileId::new_custom(),
        name: name.into(),
        running: Some(EffectSpec::pulse(RUNNING_YELLOW)),
        succeeded: Some(EffectSpec::flash(SUCCESS_GREEN, 3)),
        failed: Some(EffectSpec::flash(FAILURE_RED, 3)),
        cancelled: None,
    }
}

/// A *Run in terminal* action whose `keyFeedback` names `id`.
fn feedback_action(name: &str, id: &EffectProfileId) -> ActionInstance {
    ActionInstance {
        id: ActionInstanceId::new(),
        name: name.into(),
        action_type: ActionTypeId::new("terminal.run").unwrap(),
        parameters: ActionParameters::new()
            .with("keyFeedback", ParameterValue::Text(id.as_str().to_owned())),
        description: String::new(),
        icon: None,
        label: None,
    }
}

/// A store with a used and an unused custom profile, and a profile whose
/// action uses the first; also one using the built-in profile.
fn source() -> (SqliteStore, Profile, EffectProfile, EffectProfile) {
    let store = SqliteStore::open_in_memory().unwrap();
    let used = custom("Deploy");
    let unused = custom("Spare");
    store.save_effect_profile(&used, None).unwrap();
    store.save_effect_profile(&unused, None).unwrap();
    let mut profile = Profile::new("Work");
    profile.actions.push(feedback_action("Deploy", &used.id));
    profile.actions.push(feedback_action(
        "Build",
        &EffectProfileId::terminal_status(),
    ));
    store.save_profile(&profile).unwrap();
    (store, profile, used, unused)
}

fn exported(store: &SqliteStore, profile: Option<&Profile>) -> Payload {
    let ids = profile.map(|p| vec![p.id]);
    payload::export(store, &modules(), ids.as_deref(), OPTIONS, 1, "test").unwrap()
}

fn import(target: &SqliteStore, payload: &Payload) -> deckpilot_portability::ImportSummary {
    import_with(target, payload, |_| ())
}

/// [`import`], running `between` after the plan and before the write (as
/// another window could), with the summary corrected to what was stored,
/// as the app reports it.
fn import_with(
    target: &SqliteStore,
    payload: &Payload,
    between: impl FnOnce(&SqliteStore),
) -> deckpilot_portability::ImportSummary {
    validate(payload, &ModelCatalog::builtin()).unwrap();
    let options = ImportOptions {
        mode: ImportMode::Merge,
        profiles: payload.profiles.iter().map(|p| p.id).collect(),
        conflicts: payload
            .profiles
            .iter()
            .map(|p| (p.id, ConflictResolution::Replace))
            .collect(),
        ..ImportOptions::default()
    };
    let (changes, summary) = plan(payload, &options, target, &modules()).unwrap();
    between(target);
    summary.applied(&target.apply_changes(&changes).unwrap())
}

fn round_trip(payload: &Payload) -> Payload {
    let password = Password::new("export-password-for-tests");
    let bytes = payload::seal(payload, &password, KdfParams::for_tests()).unwrap();
    payload::open(&bytes, &password).unwrap()
}

#[test]
fn a_profile_export_carries_the_profiles_it_uses_as_version_10() {
    let (store, profile, used, _) = source();
    let payload = round_trip(&exported(&store, Some(&profile)));
    assert_eq!(payload.version, PAYLOAD_VERSION);
    assert_eq!(PAYLOAD_VERSION, 10);
    // Only the one it uses, never a built-in one.
    assert_eq!(payload.effect_profiles, [used]);
    let json = serde_json::to_value(&payload).unwrap();
    assert_eq!(json["keyEffectProfiles"].as_array().unwrap().len(), 1);
    assert!(!json.to_string().contains("\"id\":\"builtin:"));
}

#[test]
fn an_export_of_everything_carries_every_custom_profile() {
    let (store, _, used, unused) = source();
    let payload = exported(&store, None);
    assert_eq!(payload.version, PAYLOAD_VERSION);
    let mut names: Vec<&str> = payload
        .effect_profiles
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, [used.name.as_str(), unused.name.as_str()]);
}

#[test]
fn without_custom_profiles_the_export_keeps_its_version() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_effect_profile(&custom("Unused"), None).unwrap();
    let mut profile = Profile::new("Work");
    profile.actions.push(feedback_action(
        "Build",
        &EffectProfileId::terminal_status(),
    ));
    store.save_profile(&profile).unwrap();
    let payload = exported(&store, Some(&profile));
    assert!(payload.version < PAYLOAD_VERSION_WITH_WORKDAY_RULES);
    assert_eq!(payload.effect_profiles.len(), 0);
    let json = serde_json::to_string(&payload).unwrap();
    assert!(!json.contains("keyEffectProfiles"), "{json}");
}

#[test]
fn an_import_adds_the_profiles_and_the_actions_keep_their_look() {
    let (store, profile, used, _) = source();
    let payload = round_trip(&exported(&store, Some(&profile)));
    let target = SqliteStore::open_in_memory().unwrap();
    let summary = import(&target, &payload);
    assert_eq!(summary.effect_profiles, ["Deploy"]);
    assert_eq!(target.effect_profile(&used.id).unwrap(), Some(used.clone()));
    let imported = target.load_profile(profile.id).unwrap().unwrap();
    let action = imported
        .actions
        .iter()
        .find(|a| a.name == "Deploy")
        .unwrap();
    assert_eq!(
        action.parameters.text("keyFeedback"),
        Some(used.id.as_str())
    );
    // Used here, so it cannot be deleted.
    assert!(target.delete_effect_profile(&used.id).is_err());
}

/// The summary names a profile as it is stored: a taken name gets ` (2)`.
#[test]
fn the_summary_names_a_renamed_profile_as_stored() {
    let (store, profile, used, _) = source();
    let payload = exported(&store, Some(&profile));
    let target = SqliteStore::open_in_memory().unwrap();
    target.save_effect_profile(&custom("deploy"), None).unwrap();
    let summary = import(&target, &payload);
    assert_eq!(summary.effect_profiles, ["Deploy (2)"]);
    assert_eq!(
        target.effect_profile(&used.id).unwrap().unwrap().name,
        "Deploy (2)"
    );
}

/// Another window takes the planned name between the plan and the write:
/// the profile is stored as `Deploy (3)` and the summary says so, not the
/// planned `Deploy (2)`.
#[test]
fn the_summary_names_what_was_stored_when_a_name_is_taken_meanwhile() {
    let (store, profile, used, _) = source();
    let payload = exported(&store, Some(&profile));
    let target = SqliteStore::open_in_memory().unwrap();
    target.save_effect_profile(&custom("deploy"), None).unwrap();
    let summary = import_with(&target, &payload, |target| {
        target
            .save_effect_profile(&custom("Deploy (2)"), None)
            .unwrap();
    });
    assert_eq!(summary.effect_profiles, ["Deploy (3)"]);
    assert_eq!(
        target.effect_profile(&used.id).unwrap().unwrap().name,
        "Deploy (3)"
    );
}

/// An import whose new profiles do not fit is refused before anything is
/// written: no imported action names a profile that was not added.
#[test]
fn an_import_over_the_profile_limit_is_refused_whole() {
    use deckpilot_core::key_effects::profile::MAX_CUSTOM_PROFILES;
    let (store, profile, used, _) = source();
    let payload = exported(&store, Some(&profile));
    let target = SqliteStore::open_in_memory().unwrap();
    for n in 0..MAX_CUSTOM_PROFILES {
        target
            .save_effect_profile(&custom(&format!("Local {n}")), None)
            .unwrap();
    }
    validate(&payload, &ModelCatalog::builtin()).unwrap();
    let options = ImportOptions {
        mode: ImportMode::Merge,
        profiles: payload.profiles.iter().map(|p| p.id).collect(),
        ..ImportOptions::default()
    };
    let error = plan(&payload, &options, &target, &modules()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the import adds 1 effect profile(s), but only 0 more can be kept"),
        "{error}"
    );
    assert!(matches!(
        error,
        PortabilityError::Storage(deckpilot_storage::StorageError::EffectProfile(ref e))
            if e.code() == "limit"
    ));
    assert_eq!(target.effect_profile(&used.id).unwrap(), None);
    assert_eq!(target.load_profile(profile.id).unwrap(), None);
}

#[test]
fn a_local_profile_with_the_same_id_is_kept() {
    let (store, profile, used, _) = source();
    let payload = exported(&store, Some(&profile));
    let target = SqliteStore::open_in_memory().unwrap();
    let local = EffectProfile {
        name: "Deploy, my colours".into(),
        succeeded: Some(EffectSpec::flash(SUCCESS_GREEN, 1)),
        ..used.clone()
    };
    target.save_effect_profile(&local, None).unwrap();
    let summary = import(&target, &payload);
    assert_eq!(summary.effect_profiles.len(), 0);
    assert_eq!(summary.kept_effect_profiles, ["Deploy"]);
    assert_eq!(target.effect_profile(&used.id).unwrap(), Some(local));
}

#[test]
fn invalid_profiles_in_an_export_are_refused() {
    let (store, profile, ..) = source();
    let payload = exported(&store, Some(&profile));
    let mut json = serde_json::to_value(&payload).unwrap();
    // Out of the engine's bounds: a flash count of 11.
    json["keyEffectProfiles"][0]["succeeded"]["count"] = 11.into();
    let tampered: Payload = serde_json::from_value(json.clone()).unwrap();
    let error = validate(&tampered, &ModelCatalog::builtin()).unwrap_err();
    assert!(
        error.to_string().contains("count is out of range"),
        "{error}"
    );
    // A built-in profile never comes in.
    let mut builtin = payload.clone();
    builtin
        .effect_profiles
        .push(EffectProfile::terminal_status());
    assert!(validate(&builtin, &ModelCatalog::builtin()).is_err());
    // Nor one twice.
    let mut twice = payload.clone();
    twice.effect_profiles.push(twice.effect_profiles[0].clone());
    assert!(validate(&twice, &ModelCatalog::builtin()).is_err());
    // An unknown effect kind does not even decode.
    json["keyEffectProfiles"][0]["succeeded"] =
        serde_json::json!({"type": "rainbow", "color": "#000000"});
    assert!(serde_json::from_value::<Payload>(json).is_err());
}

/// What 0.21 does with a version 10 export: its importer reads at most
/// version 9 and refuses the file instead of dropping the profiles.
#[test]
fn an_older_importer_refuses_version_10() {
    let (store, profile, ..) = source();
    let payload = exported(&store, Some(&profile));
    let password = Password::new("export-password-for-tests");
    let bytes = payload::seal(&payload, &password, KdfParams::for_tests()).unwrap();
    let opened = payload::open(&bytes, &password).unwrap();
    assert_eq!(opened.version, 10);
    // 0.21's check (`open`): a version above the newest it reads.
    let newest_of_0_21 = PAYLOAD_VERSION_WITH_WORKDAY_RULES;
    assert!(opened.version > newest_of_0_21);
    let mut later = payload;
    later.version = PAYLOAD_VERSION + 1;
    let bytes = payload::seal(&later, &password, KdfParams::for_tests()).unwrap();
    assert!(matches!(
        payload::open(&bytes, &password),
        Err(PortabilityError::UnsupportedVersion(11))
    ));
}

/// An export of 0.21 (version 9, no profiles) imports as before.
#[test]
fn a_version_9_export_imports_unchanged() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut profile = Profile::new("Work");
    profile.actions.push(feedback_action(
        "Build",
        &EffectProfileId::terminal_status(),
    ));
    store.save_profile(&profile).unwrap();
    let mut payload = exported(&store, Some(&profile));
    payload.version = 9;
    let json = serde_json::to_string(&payload).unwrap();
    assert!(!json.contains("keyEffectProfiles"));
    let payload: Payload = serde_json::from_str(&json).unwrap();
    let target = SqliteStore::open_in_memory().unwrap();
    let summary = import(&target, &payload);
    assert_eq!(summary.effect_profiles.len(), 0);
    assert_eq!(
        target.load_profile(profile.id).unwrap().unwrap().actions,
        profile.actions
    );
    assert_eq!(target.effect_profiles().unwrap().len(), 1, "built-in only");
}
