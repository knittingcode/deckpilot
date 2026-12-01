//! Tests of [`super`]. Detection runs over temporary folders whose paths
//! contain spaces and non-ASCII letters; no real IDE is found or started.

use std::path::{Path, PathBuf};

use super::*;

/// A temporary folder, removed when dropped. Its path has a space and
/// non-ASCII letters, as the owner's `Projekty źródła` has.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "deckpilot ide {tag} {} {}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// The owner's repository folder `Projekty źródła/WWW`, created.
    fn repository(&self) -> PathBuf {
        let folder = self.0.join("Projekty źródła").join("WWW");
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An empty file at `path` (folders created), executable on Unix.
fn fake_executable(path: &Path) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_path_buf()
}

/// A fake application bundle with an XML `Info.plist` naming `bundle_id`.
fn fake_bundle(path: &Path, bundle_id: &str) -> PathBuf {
    let contents = path.join("Contents");
    std::fs::create_dir_all(&contents).unwrap();
    std::fs::write(
        contents.join("Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>{bundle_id}</string></dict></plist>"
        ),
    )
    .unwrap();
    path.to_path_buf()
}

fn settings(kind: IdeKind, executable: Option<&Path>, args: &[&str]) -> IdeSettings {
    IdeSettings {
        kind,
        executable: executable.map(|p| p.to_string_lossy().into_owned()),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

fn lossy(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn kinds_and_settings_serialize_as_the_contract_says() {
    for kind in IdeKind::ALL {
        assert_eq!(IdeKind::parse(kind.as_str()), Some(kind.clone()));
        assert_eq!(
            serde_json::to_value(&kind).unwrap(),
            serde_json::json!(kind.as_str())
        );
    }
    assert_eq!(IdeKind::parse("cursor"), None);
    // A name this build does not know is kept as it was, never refused.
    for name in ["idea", "PhpStorm", "", "a\nb"] {
        let kind: IdeKind = serde_json::from_value(serde_json::json!(name)).unwrap();
        assert_eq!(kind, IdeKind::Unknown(name.to_owned()));
        assert_eq!(IdeKind::from_name(name), kind);
        assert!(kind.opens_like_system());
        assert_eq!(
            serde_json::to_value(&kind).unwrap(),
            serde_json::json!(name)
        );
    }
    let unknown: IdeSettings =
        serde_json::from_value(serde_json::json!({"kind": "idea", "args": ["x"]})).unwrap();
    assert_eq!(unknown.check(), Ok(()));
    // Out of bounds: read (and opened like `system`), refused on save.
    let longest = "ż".repeat(MAX_IDE_KIND_CHARS);
    assert_eq!(
        IdeSettings::new(IdeKind::Unknown(longest.clone())).check(),
        Ok(())
    );
    for name in [
        String::new(),
        format!("{longest}x"),
        "a\nb".into(),
        "a\0".into(),
    ] {
        let settings: IdeSettings =
            serde_json::from_value(serde_json::json!({ "kind": name })).unwrap();
        assert!(settings.kind.opens_like_system());
        assert_eq!(
            settings.check(),
            Err(IdeSettingsError::InvalidKind),
            "{name:?}"
        );
        assert_eq!(IdeSettingsError::InvalidKind.code(), "invalidKind");
    }
    assert_eq!(
        serde_json::to_value(&unknown).unwrap(),
        serde_json::json!({"kind": "idea", "args": ["x"]})
    );

    let system = serde_json::to_value(IdeSettings::system()).unwrap();
    assert_eq!(system, serde_json::json!({"kind": "system"}));
    let full = IdeSettings {
        kind: IdeKind::PhpStorm,
        executable: Some("/opt/PhpStorm/bin/phpstorm.sh".into()),
        args: vec!["nosplash".into()],
    };
    let json = serde_json::to_value(&full).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "kind": "phpstorm",
            "executable": "/opt/PhpStorm/bin/phpstorm.sh",
            "args": ["nosplash"],
        })
    );
    assert_eq!(serde_json::from_value::<IdeSettings>(json).unwrap(), full);
    // The executable and the arguments are machine-local: exports and
    // imports drop them; the kind travels.
    assert_eq!(
        serde_json::to_value(full.portable()).unwrap(),
        serde_json::json!({"kind": "phpstorm"})
    );
    assert_eq!(
        serde_json::from_value::<IdeSettings>(serde_json::json!({"kind": "vscode"})).unwrap(),
        IdeSettings::new(IdeKind::VsCode)
    );
}

#[test]
fn settings_refuse_bad_executables_and_arguments() {
    let check =
        |executable: &str| settings(IdeKind::VsCode, Some(Path::new(executable)), &[]).check();
    for good in [
        "/usr/bin/code",
        "/Applications/Visual Studio Code.app",
        r"C:\Program Files\Microsoft VS Code\Code.exe",
        "D:/Tools/Code.exe",
        r"\\server\share\Code.exe",
        "/home/u/Projekty źródła/bin/code",
    ] {
        assert_eq!(check(good), Ok(()), "{good}");
    }
    let refused = |reason| Err(IdeSettingsError::RefusedExecutable(reason));
    for (bad, reason) in [
        ("", RefusedExecutable::Length),
        ("code", RefusedExecutable::Relative),
        (r"C:\Tools\run.bat::$DATA", RefusedExecutable::Colon),
        (r"C:\Tools\code.exe:evil.exe", RefusedExecutable::Colon),
        ("/opt/a:b/code", RefusedExecutable::Colon),
        (r"\\server\share\a:b.exe", RefusedExecutable::Colon),
        ("bin/code", RefusedExecutable::Relative),
        ("./code", RefusedExecutable::Relative),
        (r"\Tools\Code.exe", RefusedExecutable::Relative),
        ("C:Code.exe", RefusedExecutable::Relative),
        ("/usr/bin/co\0de", RefusedExecutable::ControlCharacter),
        ("/usr/bin/code\n--evil", RefusedExecutable::ControlCharacter),
        (r"C:\Tools\open.bat", RefusedExecutable::BatchFile),
        (r"C:\Tools\OPEN.CMD", RefusedExecutable::BatchFile),
        (r"C:\Tools\open.cmd. ", RefusedExecutable::BatchFile),
        ("/home/u/run.bat", RefusedExecutable::BatchFile),
    ] {
        assert_eq!(check(bad), refused(reason), "{bad:?}");
    }
    assert_eq!(
        check(&format!("/{}", "a".repeat(MAX_IDE_EXECUTABLE_CHARS))),
        refused(RefusedExecutable::Length)
    );
    assert_eq!(
        IdeSettingsError::RefusedExecutable(RefusedExecutable::BatchFile).code(),
        "batchFile"
    );

    let args = |args: Vec<String>| IdeSettings {
        args,
        ..IdeSettings::new(IdeKind::PhpStorm)
    };
    assert_eq!(args(vec!["x".into(); MAX_IDE_ARGS]).check(), Ok(()));
    assert_eq!(
        args(vec!["x".into(); MAX_IDE_ARGS + 1]).check(),
        Err(IdeSettingsError::TooManyArguments)
    );
    assert_eq!(args(vec!["ż".repeat(MAX_IDE_ARG_CHARS)]).check(), Ok(()));
    for bad in [
        String::new(),
        "a".repeat(MAX_IDE_ARG_CHARS + 1),
        "a\0b".into(),
        "a\nb".into(),
        "\u{1b}]52;c;x\u{7}".into(),
    ] {
        assert_eq!(
            args(vec!["ok".into(), bad.clone()]).check(),
            Err(IdeSettingsError::InvalidArgument { index: 1 }),
            "{bad:?}"
        );
    }
}

#[test]
fn working_directories_are_relative_and_portable() {
    for good in [
        "www",
        "public/www",
        "Projekty źródła/WWW",
        "a b/c",
        "v1.2",
        ".config",
        "a/.b",
    ] {
        assert_eq!(check_working_directory(good), Ok(()), "{good}");
    }
    for (bad, error) in [
        ("", WorkingDirectoryError::Length),
        ("/etc", WorkingDirectoryError::Absolute),
        ("../other", WorkingDirectoryError::Traversal),
        ("a/../../b", WorkingDirectoryError::Traversal),
        ("a/./b", WorkingDirectoryError::Traversal),
        ("a//b", WorkingDirectoryError::Traversal),
        ("a/", WorkingDirectoryError::Traversal),
        (r"a\b", WorkingDirectoryError::Character),
        (r"C:\x", WorkingDirectoryError::Character),
        ("C:/x", WorkingDirectoryError::Character),
        (" a", WorkingDirectoryError::Character),
        ("a\0", WorkingDirectoryError::Character),
        (".. /etc", WorkingDirectoryError::TrailingDotOrSpace),
        ("...", WorkingDirectoryError::TrailingDotOrSpace),
        ("foo.", WorkingDirectoryError::TrailingDotOrSpace),
        ("a /b", WorkingDirectoryError::TrailingDotOrSpace),
        ("public/www.", WorkingDirectoryError::TrailingDotOrSpace),
    ] {
        assert_eq!(check_working_directory(bad), Err(error), "{bad:?}");
    }
    assert_eq!(
        check_working_directory(&"a".repeat(MAX_WORKING_DIRECTORY_CHARS + 1)),
        Err(WorkingDirectoryError::Length)
    );
    assert_eq!(
        join_working_directory(Path::new("/src/shop"), "public/www").unwrap(),
        Path::new("/src/shop").join("public").join("www")
    );
}

#[test]
fn macos_detection_finds_bundles_by_name_and_bundle_id() {
    let scratch = Scratch::new("macos");
    let applications = scratch.path().join("Programy użytkowe");
    let home = scratch.path().join("Użytkownik Jan");
    let mut environment = IdeEnvironment::empty(Os::MacOs);
    environment.applications = vec![applications.clone()];
    environment.home = Some(home.clone());

    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), None);
    assert_eq!(detect_in(&IdeKind::System, &environment), None);

    // A bundle of another app under the IDE's name is not the IDE.
    fake_bundle(&applications.join("PhpStorm.app"), "com.example.Other");
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), None);

    // Toolbox installs into ~/Applications, with a versioned name.
    let toolbox = fake_bundle(
        &home.join("Applications").join("PhpStorm 2025.2.app"),
        "com.jetbrains.PhpStorm",
    );
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), Some(toolbox));

    let eap = fake_bundle(
        &applications.join("PhpStorm EAP.app"),
        "com.jetbrains.PhpStorm-EAP",
    );
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), Some(eap));

    let code = fake_bundle(
        &applications.join("Visual Studio Code.app"),
        "com.microsoft.VSCode",
    );
    assert_eq!(detect_in(&IdeKind::VsCode, &environment), Some(code));
}

#[test]
fn linux_detection_follows_path_toolbox_snap_and_opt() {
    let scratch = Scratch::new("linux");
    let root = scratch.path();
    let mut environment = IdeEnvironment::empty(Os::Linux);
    environment.home = Some(root.join("dom ż"));
    environment.snap_bin = Some(root.join("snap").join("bin"));
    environment.opt = Some(root.join("opt"));
    environment.path = vec![root.join("bin 1"), root.join("bin 2")];

    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), None);

    let opt = fake_executable(
        &root
            .join("opt")
            .join("JetBrains")
            .join("PhpStorm-2025.2")
            .join("bin")
            .join("phpstorm.sh"),
    );
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), Some(opt));

    let snap = fake_executable(&root.join("snap").join("bin").join("phpstorm"));
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), Some(snap));

    let toolbox = fake_executable(
        &root
            .join("dom ż")
            .join(".local/share/JetBrains/Toolbox/scripts")
            .join("phpstorm"),
    );
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), Some(toolbox));

    // PATH comes first, in order.
    let second = fake_executable(&root.join("bin 2").join("code"));
    assert_eq!(detect_in(&IdeKind::VsCode, &environment), Some(second));
    let first = fake_executable(&root.join("bin 1").join("code"));
    assert_eq!(detect_in(&IdeKind::VsCode, &environment), Some(first));
}

#[cfg(unix)]
#[test]
fn linux_detection_skips_files_that_cannot_run() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("noexec");
    let mut environment = IdeEnvironment::empty(Os::Linux);
    environment.path = vec![scratch.path().to_path_buf()];
    let code = fake_executable(&scratch.path().join("code"));
    std::fs::set_permissions(&code, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(detect_in(&IdeKind::VsCode, &environment), None);
    std::fs::create_dir_all(scratch.path().join("phpstorm")).unwrap();
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), None);
}

#[test]
fn windows_detection_prefers_the_user_install_and_the_newest_phpstorm() {
    let scratch = Scratch::new("windows");
    let root = scratch.path();
    let mut environment = IdeEnvironment::empty(Os::Windows);
    environment.local_app_data = Some(root.join("AppData Łokalne"));
    environment.program_files = vec![root.join("Program Files")];

    assert_eq!(detect_in(&IdeKind::VsCode, &environment), None);
    let machine = fake_executable(
        &root
            .join("Program Files")
            .join("Microsoft VS Code")
            .join("Code.exe"),
    );
    assert_eq!(detect_in(&IdeKind::VsCode, &environment), Some(machine));
    let user = fake_executable(
        &root
            .join("AppData Łokalne")
            .join("Programs")
            .join("Microsoft VS Code")
            .join("Code.exe"),
    );
    assert_eq!(detect_in(&IdeKind::VsCode, &environment), Some(user));

    let jetbrains = root.join("Program Files").join("JetBrains");
    fake_executable(
        &jetbrains
            .join("PhpStorm 2024.3")
            .join("bin")
            .join("phpstorm64.exe"),
    );
    let newest = fake_executable(
        &jetbrains
            .join("PhpStorm 2025.2")
            .join("bin")
            .join("phpstorm64.exe"),
    );
    fake_executable(
        &jetbrains
            .join("WebStorm 2025.2")
            .join("bin")
            .join("phpstorm64.exe"),
    );
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), Some(newest));
    let toolbox = fake_executable(
        &root
            .join("AppData Łokalne")
            .join("Programs")
            .join("PhpStorm")
            .join("bin")
            .join("phpstorm64.exe"),
    );
    assert_eq!(detect_in(&IdeKind::PhpStorm, &environment), Some(toolbox));
}

#[test]
fn plans_report_each_kind_of_failure() {
    let scratch = Scratch::new("errors");
    let folder = scratch.repository();
    let environment = IdeEnvironment::empty(Os::current());
    let vscode = IdeSettings::new(IdeKind::VsCode);

    let error = plan(&vscode, None, None, &environment).unwrap_err();
    assert!(matches!(error, IdeError::Unbound), "{error}");
    assert_eq!(error.code(), "repository-unbound");

    let missing = scratch.path().join("Projekty źródła").join("CMS");
    let error = plan(&vscode, Some(&missing), None, &environment).unwrap_err();
    assert!(
        matches!(&error, IdeError::FolderMissing(p) if *p == missing),
        "{error}"
    );
    assert_eq!(error.code(), "not-found");

    let error = plan(&vscode, Some(Path::new("relative/www")), None, &environment).unwrap_err();
    assert!(matches!(error, IdeError::InvalidPath { .. }), "{error}");
    assert_eq!(error.code(), "invalid-path");

    let file = scratch.path().join("plik.txt");
    std::fs::write(&file, b"").unwrap();
    let error = plan(&vscode, Some(&file), None, &environment).unwrap_err();
    assert!(matches!(error, IdeError::InvalidPath { .. }), "{error}");

    let error = plan(&vscode, Some(&folder), Some("../CMS"), &environment).unwrap_err();
    assert!(
        matches!(
            error,
            IdeError::InvalidWorkingDirectory(WorkingDirectoryError::Traversal)
        ),
        "{error}"
    );
    assert_eq!(error.code(), "invalid-path");
    let error = plan(&vscode, Some(&folder), Some("public"), &environment).unwrap_err();
    assert!(
        matches!(&error, IdeError::FolderMissing(p) if *p == folder.join("public")),
        "{error}"
    );

    // Nothing detected: the IDE is not installed.
    let error = plan(&vscode, Some(&folder), None, &environment).unwrap_err();
    assert!(
        matches!(
            error,
            IdeError::IdeNotFound {
                kind: IdeKind::VsCode,
                executable: None
            }
        ),
        "{error}"
    );
    assert_eq!(error.code(), "ide-not-found");
    // An executable that was set but does not exist.
    let gone = scratch.path().join("nie ma").join("code");
    let error = plan(
        &settings(IdeKind::VsCode, Some(&gone), &[]),
        Some(&folder),
        None,
        &environment,
    )
    .unwrap_err();
    assert!(
        matches!(&error, IdeError::IdeNotFound { executable: Some(p), .. } if *p == gone),
        "{error}"
    );

    // Refused before anything is looked at.
    for executable in [
        "code",
        r"C:\Tools\code.cmd",
        "/opt/x/run.bat",
        "/usr/bin/co\u{7}de",
    ] {
        let refused = IdeSettings {
            executable: Some(executable.into()),
            ..IdeSettings::new(IdeKind::PhpStorm)
        };
        let error = plan(&refused, Some(&folder), None, &environment).unwrap_err();
        assert!(
            matches!(error, IdeError::RefusedExecutable(_)),
            "{executable}: {error}"
        );
        assert_eq!(error.code(), "invalid-path");
    }
    let bad_args = settings(IdeKind::PhpStorm, None, &["a\0b"]);
    let error = plan(&bad_args, Some(&folder), None, &environment).unwrap_err();
    assert!(matches!(error, IdeError::InvalidArguments(_)), "{error}");
}

/// A detected or set executable is started directly: arguments, then the
/// folder last; the folder's spaces and letters reach it unchanged.
#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
fn executables_get_the_arguments_and_then_the_folder() {
    let scratch = Scratch::new("direct");
    let folder = scratch.repository();
    std::fs::create_dir_all(folder.join("public")).unwrap();
    let os = Os::current();
    let mut environment = IdeEnvironment::empty(os);
    let detected = if os == Os::Windows {
        environment.local_app_data = Some(scratch.path().join("Lokalne dane"));
        fake_executable(
            &scratch
                .path()
                .join("Lokalne dane")
                .join("Programs")
                .join("Microsoft VS Code")
                .join("Code.exe"),
        )
    } else {
        environment.path = vec![scratch.path().join("narzędzia bin")];
        fake_executable(&scratch.path().join("narzędzia bin").join("code"))
    };

    let vscode = settings(IdeKind::VsCode, None, &["--new-window"]);
    let launch = plan(&vscode, Some(&folder), None, &environment).unwrap();
    assert_eq!(launch.program, lossy(&detected));
    assert_eq!(launch.args, ["--new-window".to_owned(), lossy(&folder)]);
    assert!(!launch.wait);

    let launch = plan(&vscode, Some(&folder), Some("public"), &environment).unwrap();
    assert_eq!(launch.args.last().unwrap(), &lossy(&folder.join("public")));

    let own = fake_executable(&scratch.path().join("Moje IDE").join(if os == Os::Windows {
        "phpstorm64.exe"
    } else {
        "phpstorm.sh"
    }));
    let phpstorm = settings(IdeKind::PhpStorm, Some(&own), &["nosplash", "a b"]);
    let launch = plan(&phpstorm, Some(&folder), None, &environment).unwrap();
    assert_eq!(launch.program, lossy(&own));
    assert_eq!(
        launch.args,
        ["nosplash".to_owned(), "a b".into(), lossy(&folder)]
    );
    assert!(!launch.program.to_ascii_lowercase().contains("cmd"));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_bundles_open_with_open_and_the_arguments_after_args() {
    let scratch = Scratch::new("bundle");
    let folder = scratch.repository();
    let mut environment = IdeEnvironment::empty(Os::MacOs);
    environment.applications = vec![scratch.path().join("Aplikacje")];
    let bundle = fake_bundle(
        &scratch.path().join("Aplikacje").join("PhpStorm.app"),
        "com.jetbrains.PhpStorm",
    );

    let launch = plan(
        &IdeSettings::new(IdeKind::PhpStorm),
        Some(&folder),
        None,
        &environment,
    )
    .unwrap();
    assert_eq!(launch.program, "open");
    assert_eq!(
        launch.args,
        ["-a".to_owned(), lossy(&bundle), lossy(&folder)]
    );
    assert!(launch.wait);

    let with_args = settings(IdeKind::PhpStorm, Some(&bundle), &["nosplash"]);
    let launch = plan(&with_args, Some(&folder), None, &environment).unwrap();
    assert_eq!(
        launch.args,
        [
            "-a".to_owned(),
            lossy(&bundle),
            lossy(&folder),
            "--args".into(),
            "nosplash".into()
        ]
    );

    // A command-line tool set by hand is started directly.
    let tool = fake_executable(&scratch.path().join("bin ż").join("code"));
    let launch = plan(
        &settings(IdeKind::VsCode, Some(&tool), &[]),
        Some(&folder),
        None,
        &environment,
    )
    .unwrap();
    assert_eq!(launch.program, lossy(&tool));
    assert_eq!(launch.args, [lossy(&folder)]);
}

#[test]
fn the_system_kind_opens_the_folder_with_the_default_handler() {
    let scratch = Scratch::new("system");
    let folder = scratch.repository();
    let os = Os::current();
    let launch = plan(
        &IdeSettings::system(),
        Some(&folder),
        None,
        &IdeEnvironment::empty(os),
    )
    .unwrap();
    assert_eq!(
        launch,
        crate::launch::plan(os, &OpenTarget::Path(folder.clone())).unwrap()
    );
    match os {
        Os::MacOs => assert_eq!(launch.program, "open"),
        Os::Linux => assert_eq!(launch.program, "xdg-open"),
        Os::Windows => assert!(launch.program.ends_with("explorer.exe")),
        Os::Other => {}
    }
    assert_eq!(launch.args.last().unwrap(), &lossy(&folder));
    // An unknown kind opens like the system default; nothing is detected.
    let unknown = IdeSettings::new(IdeKind::Unknown("idea".into()));
    assert_eq!(
        plan(&unknown, Some(&folder), None, &IdeEnvironment::empty(os)).unwrap(),
        launch
    );
}
