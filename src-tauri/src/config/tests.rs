//! Unit tests for application settings, projects registry, repo config (with `dgs.json` fallback
//! and caching), and per-repo state/ignore persistence.

use std::collections::BTreeMap;
use std::fs;

use crate::config::*;
use crate::error::ErrorCategory;

#[test]
fn legacy_jira_config_is_normalized_and_unchanged_cache_is_not_rewritten() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    let git_dir = repo.join(".git");
    let legacy = repo.join(LEGACY_REPO_CONFIG_FILENAME);
    let original = r#"{"TaskTracker":{"Type":"jira","Config":{"RestAPI":"https://jira.example.test/","Board":7},"UserSettings":[{"Name":"APIToken","DefaultValue":"must-not-be-used"}]}}"#;
    fs::write(&legacy, original).unwrap();

    let first = load_repo_config(repo, &git_dir).unwrap();
    assert_eq!(first.source, RepoConfigSource::LegacyDgsJson);
    let tracker = first.config.task_tracker.unwrap();
    assert_eq!(tracker.config["baseUrl"], "https://jira.example.test/");
    assert_eq!(tracker.config["Board"], 7);
    assert!(tracker.user_settings[0].secret);
    assert!(tracker.user_settings[0].default_value.is_none());

    let cache_path = repo_config_cache_path(&git_dir);
    let cache = fs::read_to_string(&cache_path).unwrap();
    assert!(!cache.contains("must-not-be-used"));
    // A semantically identical cache with different formatting must not get a filesystem update.
    let unchanged = format!("\n{cache}");
    fs::write(&cache_path, &unchanged).unwrap();
    load_repo_config(repo, &git_dir).unwrap();
    assert_eq!(fs::read_to_string(&cache_path).unwrap(), unchanged);

    fs::write(&legacy, original.replace("jira.example.test", "other.example.test")).unwrap();
    load_repo_config(repo, &git_dir).unwrap();
    fs::remove_file(&legacy).unwrap();
    let cached = load_repo_config(repo, &git_dir).unwrap();
    assert_eq!(cached.source, RepoConfigSource::Cached);
    assert_eq!(
        cached.config.task_tracker.unwrap().config["baseUrl"],
        "https://other.example.test/"
    );
}

#[test]
fn app_settings_defaults_round_trip_and_unknown_fields_degrade_cleanly() {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    let paths = ConfigPaths::from_base_dir(dir.path());

    // Missing file yields defaults, with ui_layout = None for first-launch picker.
    let defaults = load_app_settings(paths.app_dir()).expect("default settings should load");
    assert_eq!(defaults.version, APP_SETTINGS_VERSION);
    assert_eq!(defaults.theme, ThemeMode::Dark);
    assert_eq!(defaults.language, Language::En);
    assert_eq!(defaults.ui_layout, None);
    assert_eq!(
        defaults.remote_poll_interval_secs,
        DEFAULT_REMOTE_POLL_INTERVAL_SECS
    );
    assert!(defaults.auto_regen_sln);
    assert_eq!(defaults.update_channel, UpdateChannel::Stable);

    // Save custom settings atomically and round-trip.
    let custom = AppSettings {
        version: APP_SETTINGS_VERSION,
        theme: ThemeMode::Light,
        language: Language::Ru,
        ui_layout: Some(UiLayout::Modern),
        external_tools: ExternalToolsConfig {
            diff_tool: Some("p4merge".to_string()),
            merge_tool: Some("kdiff3".to_string()),
            text_editor: Some("code".to_string()),
        },
        git_path_override: Some("/usr/local/bin/git".to_string()),
        remote_poll_interval_secs: 30,
        auto_regen_sln: false,
        lfs_auto_unlock_on_commit: true,
        lfs_auto_unlock_on_revert: false,
        tray: TraySettings {
            minimize_to_tray: true,
            start_minimized: false,
            autostart: true,
        },
        update_channel: UpdateChannel::Qa,
        mcp: McpSettings {
            task_transition_policy: McpTaskActionPolicy::AutoApprove,
            task_comment_policy: McpTaskActionPolicy::AlwaysConfirm,
        },
    };

    let written_path =
        save_app_settings(paths.app_dir(), &custom).expect("settings save should succeed");
    assert_eq!(written_path, paths.settings_file());

    let reloaded = load_app_settings(paths.app_dir()).expect("reloaded settings should parse");
    assert_eq!(reloaded, custom);

    // Verify no leftover temporary files remain after atomic write.
    let entries: Vec<_> = fs::read_dir(paths.app_dir())
        .expect("app dir should exist")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec![APP_SETTINGS_FILENAME.to_string()]);

    // Partial JSON with unknown future fields degrades cleanly via serde defaults.
    let partial_json = r#"{
        "theme": "light",
        "unknownFutureField": { "nested": [1, 2, 3] },
        "anotherDeprecatedFlag": true
    }"#;
    fs::write(paths.settings_file(), partial_json).expect("write partial settings");
    let degraded = load_app_settings(paths.app_dir()).expect("partial settings should parse");
    assert_eq!(degraded.theme, ThemeMode::Light);
    assert_eq!(degraded.language, Language::En);
    assert_eq!(degraded.ui_layout, None);
    assert_eq!(
        degraded.remote_poll_interval_secs,
        DEFAULT_REMOTE_POLL_INTERVAL_SECS
    );
    assert!(degraded.auto_regen_sln);
}

#[test]
fn projects_registry_crud_and_atomic_persistence() {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    let paths = ConfigPaths::from_base_dir(dir.path());

    let mut reg = load_projects_registry(paths.app_dir()).expect("empty registry should load");
    assert!(reg.list().is_empty());

    let mut overrides = BTreeMap::new();
    overrides.insert("ueVersion".to_string(), "5.4".to_string());

    let entry_a = ProjectEntry {
        id: "proj-a".to_string(),
        name: "GameA".to_string(),
        path: "/repos/GameA".to_string(),
        project_file: Some("GameA.uproject".to_string()),
        adapter_id: "unreal".to_string(),
        engine_path_override: Some("/opt/UE_5.4".to_string()),
        custom_overrides: overrides,
    };
    reg.add(entry_a.clone()).expect("add proj-a should succeed");

    // Duplicate ID rejected.
    let dup_id_err = reg.add(entry_a.clone()).expect_err("duplicate id rejected");
    assert_eq!(dup_id_err.category, ErrorCategory::InvalidInput);

    // Duplicate normalized path rejected (trailing slash / backslashes).
    let dup_path_err = reg
        .add(ProjectEntry {
            id: "proj-b".to_string(),
            name: "GameA Copy".to_string(),
            path: "\\repos\\GameA\\".to_string(),
            project_file: None,
            adapter_id: DEFAULT_ADAPTER_ID.to_string(),
            engine_path_override: None,
            custom_overrides: BTreeMap::new(),
        })
        .expect_err("duplicate normalized path rejected");
    assert_eq!(dup_path_err.category, ErrorCategory::InvalidInput);

    // Save and reload.
    save_projects_registry(paths.app_dir(), &reg).expect("save registry");
    let mut loaded = load_projects_registry(paths.app_dir()).expect("reload registry");
    assert_eq!(loaded, reg);
    assert_eq!(loaded.find_by_path("/repos/GameA/"), Some(&entry_a));

    // Update entry.
    let mut updated = entry_a.clone();
    updated.name = "GameA Renamed".to_string();
    loaded.update(updated.clone()).expect("update should succeed");
    assert_eq!(loaded.get("proj-a"), Some(&updated));

    // Remove entry.
    assert!(loaded.remove("proj-a"));
    assert!(!loaded.remove("proj-a"));
    assert!(loaded.list().is_empty());
}

#[test]
fn repo_config_loads_gitquay_json_dgs_fallback_and_cached_copy() {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    let repo_root = dir.path();
    let git_dir = repo_root.join(".git");
    fs::create_dir_all(&git_dir).expect("create .git dir");

    // 1. No config files -> Default.
    let default_loaded = load_repo_config(repo_root, &git_dir).expect("default repo config");
    assert_eq!(default_loaded.source, RepoConfigSource::Default);
    assert_eq!(default_loaded.config, RepoConfig::default());

    // 2. Legacy `dgs.json` with PascalCase aliases and unknown fields.
    let dgs_json = r#"{
        "Version": 2,
        "SSHPublicURL": "https://gitlab.example.com/-/user_settings/ssh_keys",
        "CommitFilters": ["^WIP:", "temp"],
        "Locks": {
            "Enabled": true,
            "UnlockOnCommit": true
        },
        "TaskTracker": {
            "Type": "jira",
            "HelpURL": "https://wiki.example.com/jira",
            "Config": { "baseUrl": "https://jira.example.com" },
            "UserSettings": [
                { "Key": "apiToken", "Label": "API Token", "Secret": true, "Required": true }
            ]
        },
        "LegacyDeprecatedSection": { "foo": "bar" }
    }"#;
    fs::write(repo_root.join(LEGACY_REPO_CONFIG_FILENAME), dgs_json).expect("write dgs.json");

    let from_dgs = load_repo_config(repo_root, &git_dir).expect("dgs.json fallback should load");
    assert_eq!(from_dgs.source, RepoConfigSource::LegacyDgsJson);
    assert_eq!(from_dgs.config.version, Some(2));
    assert_eq!(
        from_dgs.config.ssh_public_url.as_deref(),
        Some("https://gitlab.example.com/-/user_settings/ssh_keys")
    );
    assert_eq!(from_dgs.config.commit_filters, vec!["^WIP:", "temp"]);
    assert_eq!(
        from_dgs.config.lfs_locks,
        Some(LfsLocksConfig {
            enabled: true,
            unlock_on_commit: true,
            unlock_on_revert: false,
        })
    );
    let tracker = from_dgs
        .config
        .task_tracker
        .as_ref()
        .expect("taskTracker should be parsed");
    assert_eq!(tracker.provider_type.as_deref(), Some("jira"));
    assert_eq!(
        tracker.help_url.as_deref(),
        Some("https://wiki.example.com/jira")
    );
    assert_eq!(tracker.user_settings.len(), 1);
    assert!(tracker.user_settings[0].secret);
    assert!(repo_config_cache_path(&git_dir).is_file());

    // 3. `gitquay.json` takes precedence over `dgs.json`.
    let gitquay_json = r#"{
        "version": 1,
        "sshPublicUrl": "https://github.com/settings/keys",
        "branchNaming": {
            "defaultTemplate": "feature/{taskKey}",
            "templates": {
                "bug": "bugfix/{taskKey}",
                "feature": "feature/{taskKey}"
            },
            "validationRegex": "^(feature|bugfix)/[A-Z]+-[0-9]+$",
            "validationHint": "Use feature/PROJ-123",
            "strict": true
        },
        "lfsLocks": {
            "enabled": true,
            "unlockOnCommit": false
        },
        "futureFieldIgnored": 42
    }"#;
    fs::write(repo_root.join(REPO_CONFIG_FILENAME), gitquay_json).expect("write gitquay.json");

    let from_primary =
        load_repo_config(repo_root, &git_dir).expect("gitquay.json should take precedence");
    assert_eq!(from_primary.source, RepoConfigSource::GitQuayJson);
    assert_eq!(
        from_primary.config.ssh_public_url.as_deref(),
        Some("https://github.com/settings/keys")
    );
    let naming = from_primary
        .config
        .branch_naming
        .as_ref()
        .expect("branchNaming parsed");
    assert!(naming.strict);
    assert_eq!(
        naming.templates.get("bug").map(String::as_str),
        Some("bugfix/{taskKey}")
    );

    // 4. Mid-checkout: `gitquay.json` becomes temporarily unreadable/corrupt -> falls back to cache!
    fs::write(repo_root.join(REPO_CONFIG_FILENAME), "{ truncated mid checkout").expect("corrupt");
    let from_cache_on_corrupt =
        load_repo_config(repo_root, &git_dir).expect("should fall back to cached copy");
    assert_eq!(from_cache_on_corrupt.source, RepoConfigSource::Cached);
    assert_eq!(from_cache_on_corrupt.config, from_primary.config);
    assert!(from_cache_on_corrupt.fallback_warning.is_some());

    // 5. Both `gitquay.json` and `dgs.json` removed -> still falls back to cached copy.
    fs::remove_file(repo_root.join(REPO_CONFIG_FILENAME)).expect("remove gitquay.json");
    fs::remove_file(repo_root.join(LEGACY_REPO_CONFIG_FILENAME)).expect("remove dgs.json");
    let from_cache_on_missing =
        load_repo_config(repo_root, &git_dir).expect("should fall back to cached copy");
    assert_eq!(from_cache_on_missing.source, RepoConfigSource::Cached);
    assert_eq!(from_cache_on_missing.config, from_primary.config);
    assert!(from_cache_on_missing.fallback_warning.is_none());
}

#[test]
fn repo_config_falls_back_to_dgs_when_primary_unreadable_without_cache_and_surfaces_cache_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_root = dir.path();
    let git_dir = repo_root.join(".git");
    fs::create_dir_all(&git_dir).expect("create .git");

    // Corrupt `gitquay.json` with valid `dgs.json` and no cache -> falls back to `dgs.json`
    // and surfaces a structured fallback_warning.
    fs::write(repo_root.join(REPO_CONFIG_FILENAME), "{ broken json").expect("write bad primary");
    fs::write(
        repo_root.join(LEGACY_REPO_CONFIG_FILENAME),
        r#"{ "Version": 3, "SSHPublicURL": "https://fallback.example/ssh" }"#,
    )
    .expect("write valid dgs.json");

    let loaded = load_repo_config(repo_root, &git_dir).expect("should fall back to dgs.json");
    assert_eq!(loaded.source, RepoConfigSource::LegacyDgsJson);
    assert_eq!(loaded.config.version, Some(3));
    assert_eq!(
        loaded.config.ssh_public_url.as_deref(),
        Some("https://fallback.example/ssh")
    );
    let warn = loaded
        .fallback_warning
        .expect("fallback_warning must surface primary parse error");
    assert_eq!(warn.stage, "config.repo.parse");
    assert!(loaded.cache_warning.is_none());

    // Place a directory at `config.cached.json` so cache refresh fails -> cache_warning surfaces
    // structured diagnostic instead of being silently discarded.
    let cache_path = repo_config_cache_path(&git_dir);
    fs::remove_file(&cache_path).expect("remove existing cache file");
    fs::create_dir_all(&cache_path).expect("replace cache path with directory to force write error");
    fs::write(
        repo_root.join(REPO_CONFIG_FILENAME),
        r#"{ "version": 4 }"#,
    )
    .expect("write valid primary");

    let with_cache_err =
        load_repo_config(repo_root, &git_dir).expect("primary config still loads");
    assert_eq!(with_cache_err.source, RepoConfigSource::GitQuayJson);
    assert_eq!(with_cache_err.config.version, Some(4));
    let cache_warn = with_cache_err
        .cache_warning
        .expect("cache write failure must be surfaced as structured diagnostic");
    assert_eq!(cache_warn.category, ErrorCategory::Io);
}

#[test]
fn save_repo_state_rejects_credential_bearing_and_malformed_proxy_urls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let git_dir = dir.path().join(".git");
    fs::create_dir_all(&git_dir).expect("create .git");

    for bad_url in [
        "http://alice:secret@proxy.local:8080",
        "socks5://token@proxy.local:1080",
        "proxy.local:8080",
        "ftp://proxy.local:21",
        "http://proxy.local:8080 with spaces",
        "",
    ] {
        let state = RepoLocalState {
            task_tracker_proxy: Some(ProxyConfig {
                url: bad_url.to_string(),
                username: None,
            }),
            ..RepoLocalState::default()
        };
        let err = save_repo_state(&git_dir, &state)
            .expect_err(&format!("expected proxy URL '{bad_url}' to be rejected"));
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    // Valid sanitized proxy URL succeeds.
    let valid = RepoLocalState {
        task_tracker_proxy: Some(ProxyConfig {
            url: "http://proxy.local:8080".to_string(),
            username: Some("alice".to_string()),
        }),
        ..RepoLocalState::default()
    };
    save_repo_state(&git_dir, &valid).expect("valid proxy URL should persist");
}

#[test]
fn save_local_ignore_rejects_unrepresentable_and_escaping_paths_and_normalizes_valid_ones() {
    let dir = tempfile::tempdir().expect("tempdir");
    let git_dir = dir.path().join(".git");
    fs::create_dir_all(&git_dir).expect("create .git");

    for bad in [
        "",
        " ",
        " scratch",
        "scratch ",
        "\tscratch",
        "#comment",
        "foo\nbar",
        "foo\rbar",
        "foo\0bar",
        "../outside.txt",
        "a/../../outside.txt",
        r"C:\Windows\System32\cmd.exe",
        "./#scratch",
        "/#scratch",
        "./C:/outside.txt",
        "/C:/outside.txt",
        "./ scratch",
        "/ scratch",
        "./scratch /",
        "\u{feff}scratch",
        "./\u{feff}scratch",
    ] {
        let err = save_local_ignore(&git_dir, &[bad.to_string()])
            .expect_err(&format!("expected ignore entry '{bad:?}' to be rejected"));
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    // UTF-8 BOM is stripped only at the file boundary, never per line.
    assert_eq!(
        parse_ignore_lines("\u{feff}Content/A.uasset\n\u{feff}scratch\nSource/B.cpp\n"),
        vec![
            "Content/A.uasset".to_string(),
            "Source/B.cpp".to_string(),
        ]
    );

    let valid_inputs = vec![
        "./a//b/./c\\d/".to_string(),
        "Content/Maps/#Level.umap".to_string(),
        "Content/My Asset.uasset".to_string(),
        "dir/ sub/file.txt".to_string(),
        "a/b/c/d".to_string(),
    ];
    save_local_ignore(&git_dir, &valid_inputs).expect("valid normalized paths should persist");
    let reloaded = load_local_ignore(&git_dir).unwrap();
    assert_eq!(
        reloaded,
        vec![
            "a/b/c/d".to_string(),
            "Content/Maps/#Level.umap".to_string(),
            "Content/My Asset.uasset".to_string(),
            "dir/ sub/file.txt".to_string(),
        ]
    );
    // Every accepted entry round-trips identically.
    save_local_ignore(&git_dir, &reloaded).expect("re-save round-trip");
    assert_eq!(load_local_ignore(&git_dir).unwrap(), reloaded);
}

#[test]
fn repo_state_and_local_ignore_persist_and_normalize_cleanly() {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    let git_dir = dir.path().join(".git");
    fs::create_dir_all(&git_dir).expect("create .git");

    // Defaults when absent.
    assert_eq!(
        load_repo_state(&git_dir).expect("default state"),
        RepoLocalState::default()
    );
    assert!(load_local_ignore(&git_dir).expect("default ignore").is_empty());

    // Save & reload repo state.
    let mut settings = BTreeMap::new();
    settings.insert("username".to_string(), "allex".to_string());
    let state = RepoLocalState {
        version: REPO_STATE_VERSION,
        favorite_branches: vec!["main".to_string(), "feature/PROJ-42".to_string()],
        task_tracker_proxy: Some(ProxyConfig {
            url: "socks5://127.0.0.1:1080".to_string(),
            username: Some("proxyuser".to_string()),
        }),
        task_tracker_settings: settings,
        task_tracker_trust: None,
        preferences: crate::config::repo_state::ProjectPreferences {
            auto_prefix_commit_message: false,
            branch_user_handle: Some("allex".into()),
        },
    };
    save_repo_state(&git_dir, &state).expect("save repo state");
    assert_eq!(load_repo_state(&git_dir).expect("reload state"), state);

    // Parse line-based ignore file content (comments, blank lines, and normalization).
    let parsed_lines = parse_ignore_lines(
        "  # comment line  \n\n.\\Content\\Scratch\\Test.uasset\n/Content/Scratch/Test.uasset\nSource\\LocalNotes.txt/\n",
    );
    assert_eq!(
        parsed_lines,
        vec![
            "Content/Scratch/Test.uasset".to_string(),
            "Source/LocalNotes.txt".to_string(),
        ]
    );

    // Save & reload normalized local ignore list directly.
    let raw_ignores = vec![
        r".\Content\Scratch\Test.uasset".to_string(),
        "/Content/Scratch/Test.uasset".to_string(),
        "Source\\LocalNotes.txt/".to_string(),
    ];
    save_local_ignore(&git_dir, &raw_ignores).expect("save local ignore");
    let loaded_ignores = load_local_ignore(&git_dir).expect("reload local ignore");
    assert_eq!(
        loaded_ignores,
        vec![
            "Content/Scratch/Test.uasset".to_string(),
            "Source/LocalNotes.txt".to_string(),
        ]
    );
}
