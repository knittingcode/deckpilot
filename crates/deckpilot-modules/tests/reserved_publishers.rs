//! Every built-in module id is a reserved publisher id (architecture
//! section 7, rule 1).
//!
//! `deckpilot-plugin-manifest` mirrors the module ids in
//! `RESERVED_PUBLISHERS` by hand, because it does not depend on the app's
//! crates. This test keeps the mirror in step with [`builtin`] (#648).

use deckpilot_core::Os;
use deckpilot_modules::builtin;
use deckpilot_plugin_manifest::RESERVED_PUBLISHERS;

/// Every [`Os`], so a new variant has to be added here.
fn every_os() -> [Os; 4] {
    // Exhaustive on purpose: a new variant stops this from compiling.
    let _ = |os: Os| match os {
        Os::Linux | Os::MacOs | Os::Windows | Os::Other => (),
    };
    [Os::Linux, Os::MacOs, Os::Windows, Os::Other]
}

#[test]
fn every_builtin_module_id_is_a_reserved_publisher() {
    let mut missing = Vec::new();
    for os in every_os() {
        let registry = builtin(os);
        let modules = registry.modules();
        assert!(!modules.is_empty(), "no built-in modules for {os:?}");
        for module in modules {
            let id = module.manifest.id.to_string();
            if !RESERVED_PUBLISHERS.contains(&id.as_str()) && !missing.contains(&id) {
                missing.push(id);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "built-in module ids missing from RESERVED_PUBLISHERS \
         (crates/deckpilot-plugin-manifest/src/identity.rs): {missing:?}"
    );
}
