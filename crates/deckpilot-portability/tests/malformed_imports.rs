//! A file that cannot be read is refused with where and what kind of
//! problem it has, never with a part of the file: a workflow file or a
//! configuration export may hold secrets, and the error reaches the app
//! (and any log of it).

use deckpilot_portability::workflow_file::{
    WORKFLOW_FILE_FORMAT, WORKFLOW_FILE_KIND, read_workflow_file,
};
use deckpilot_portability::{PortabilityError, archive, payload};
use deckpilot_storage::crypto::{KdfParams, Password};

const MARKER: &str = "marker-hunter2";

fn assert_no_marker(error: &PortabilityError) {
    let shown = error.to_string();
    let debug = format!("{error:?}");
    assert!(
        !shown.contains(MARKER),
        "the error repeats the file: {shown}"
    );
    assert!(
        !debug.contains(MARKER),
        "the error's debug form repeats the file: {debug}"
    );
}

fn workflow_file(workflow: &serde_json::Value) -> Vec<u8> {
    serde_json::json!({
        "kind": WORKFLOW_FILE_KIND,
        "format": WORKFLOW_FILE_FORMAT,
        "workflow": workflow,
    })
    .to_string()
    .into_bytes()
}

#[test]
fn a_workflow_file_of_the_wrong_shape_is_refused_without_its_content() {
    // A string where a workflow belongs, and an unknown variant: serde
    // names both values in its own message.
    for file in [
        workflow_file(&serde_json::json!(MARKER)),
        workflow_file(&serde_json::json!({ "id": MARKER })),
        workflow_file(&serde_json::json!({ "graph": { "version": MARKER } })),
    ] {
        let error = read_workflow_file(&file).unwrap_err();
        assert!(
            matches!(error, PortabilityError::Json(_)),
            "unexpected error: {error}"
        );
        assert_no_marker(&error);
        assert!(
            error.to_string().contains("wrong type"),
            "the error says what kind of problem it is: {error}"
        );
    }
}

#[test]
fn a_workflow_file_that_is_not_json_is_refused_with_its_position_only() {
    let file = format!("{{\n  \"kind\": \"{WORKFLOW_FILE_KIND}\",\n  {MARKER}\n}}");
    let error = read_workflow_file(file.as_bytes()).unwrap_err();
    assert_no_marker(&error);
    let shown = error.to_string();
    assert!(
        shown.contains("line 3, column"),
        "the error says where the problem is: {shown}"
    );
}

#[test]
fn a_configuration_export_of_the_wrong_shape_is_refused_without_its_content() {
    let password = Password::new("test-export-malformed-0001".to_owned());
    for plaintext in [
        format!("{{\"version\": \"{MARKER}\"}}"),
        format!("{{\"version\": 1, \"profiles\": [{MARKER}]}}"),
    ] {
        let bytes = archive::seal(
            plaintext.as_bytes(),
            &password,
            KdfParams::for_tests(),
            1,
            "t",
        )
        .unwrap();
        let error = payload::open(&bytes, &password).unwrap_err();
        assert!(
            matches!(error, PortabilityError::Json(_)),
            "unexpected error: {error}"
        );
        assert_no_marker(&error);
        assert!(
            error.to_string().contains("line 1, column"),
            "the error says where the problem is: {error}"
        );
    }
}
