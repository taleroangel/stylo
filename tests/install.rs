use std::{fs, path::Path};

use stylo::{
    config::Config,
    installer::{Installer, Options},
    manifest::{InstalledEntry, InstalledFile, Manifest},
    paths::Paths,
};

/// A minimal sfnt header is enough for format detection; metadata parsing is
/// best-effort, so stylo installs files it cannot fully parse.
fn write_fake_font(path: &Path) {
    let mut bytes = b"\x00\x01\x00\x00".to_vec();
    bytes.extend_from_slice(b"stylo test font payload");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn test_paths(root: &Path) -> Paths {
    Paths::custom(
        root.join("home"),
        root.join("config/stylo/config.yaml"),
        root.join("config/stylo"),
        root.join("cache"),
        root.join("data"),
        root.join("state"),
        root.join("fonts"),
    )
}

fn write_config(path: &Path, fonts: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!("settings:\n  refresh_cache: false\nfonts:\n{fonts}"),
    )
    .unwrap();
}

#[test]
fn installs_updates_and_removes_a_local_font() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let paths = test_paths(root);

    let source = root.join("source/Demo.ttf");
    write_fake_font(&source);

    write_config(
        &paths.config_file,
        &format!("  - name: Demo\n    source: {}\n", source.display()),
    );

    let config = Config::load(&paths.config_file).unwrap();
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    let summary = installer.install(&config.enabled_entries()).unwrap();

    assert_eq!(summary.installed, 1);
    assert_eq!(summary.failed, 0);

    let manifest = Manifest::load(&paths.manifest_file).unwrap();
    let entry = manifest.entries.get("demo").unwrap();
    assert_eq!(entry.files.len(), 1);
    assert!(entry.files[0].path.is_file());

    // A second run is a no-op.
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    let summary = installer.install(&config.enabled_entries()).unwrap();
    assert_eq!(summary.skipped, 1);

    // Changing `version` forces a reinstall.
    write_config(
        &paths.config_file,
        &format!(
            "  - name: Demo\n    source: {}\n    version: \"2\"\n",
            source.display()
        ),
    );
    let config = Config::load(&paths.config_file).unwrap();
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    let summary = installer.install(&config.enabled_entries()).unwrap();
    assert_eq!(summary.updated, 1);

    // Removal deletes the recorded file and the manifest entry.
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    let summary = installer.remove(&["demo".to_string()]).unwrap();
    assert_eq!(summary.removed, 1);

    let manifest = Manifest::load(&paths.manifest_file).unwrap();
    assert!(manifest.entries.is_empty());
    assert_eq!(fs::read_dir(&paths.font_dir).unwrap().count(), 0);
}

#[test]
fn identical_file_names_do_not_collide() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let paths = test_paths(root);

    let first = root.join("first/Shared.ttf");
    let second = root.join("second/Shared.ttf");
    write_fake_font(&first);
    write_fake_font(&second);

    write_config(
        &paths.config_file,
        &format!(
            "  - name: First\n    source: {}\n  - name: Second\n    source: {}\n",
            first.display(),
            second.display()
        ),
    );

    let config = Config::load(&paths.config_file).unwrap();
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    let summary = installer.install(&config.enabled_entries()).unwrap();
    assert_eq!(summary.installed, 2);

    let manifest = Manifest::load(&paths.manifest_file).unwrap();
    let first = &manifest.entries.get("first").unwrap().files[0].path;
    let second = &manifest.entries.get("second").unwrap().files[0].path;

    assert_ne!(first, second);
    assert!(first.is_file());
    assert!(second.is_file());
}

#[test]
fn prune_removes_entries_missing_from_the_config() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let paths = test_paths(root);

    let first = root.join("first/One.ttf");
    let second = root.join("second/Two.ttf");
    write_fake_font(&first);
    write_fake_font(&second);

    write_config(
        &paths.config_file,
        &format!(
            "  - name: One\n    source: {}\n  - name: Two\n    source: {}\n",
            first.display(),
            second.display()
        ),
    );

    let config = Config::load(&paths.config_file).unwrap();
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    installer.install(&config.enabled_entries()).unwrap();

    write_config(
        &paths.config_file,
        &format!("  - name: One\n    source: {}\n", first.display()),
    );

    let config = Config::load(&paths.config_file).unwrap();
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    assert_eq!(
        installer.orphans(&config.enabled_entries()),
        vec![("two".to_string(), "Two".to_string())]
    );

    let summary = installer.sync(&config.enabled_entries(), true).unwrap();
    assert_eq!(summary.removed, 1);

    let manifest = Manifest::load(&paths.manifest_file).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    assert!(manifest.entries.contains_key("one"));
}

#[test]
fn removal_refuses_paths_that_escape_the_font_directory() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let paths = test_paths(root);
    fs::create_dir_all(&paths.font_dir).unwrap();

    // `outside.ttf` is lexically below the font dir but escapes it via `..`.
    let outside = root.join("outside.ttf");
    write_fake_font(&outside);

    let mut manifest = Manifest::default();
    manifest.entries.insert(
        "evil".to_string(),
        InstalledEntry {
            name: "Evil".to_string(),
            source: "/tmp/evil.ttf".to_string(),
            version: None,
            checksum: None,
            installed_at: "2026-01-01T00:00:00Z".to_string(),
            font_dir: paths.font_dir.clone(),
            files: vec![InstalledFile {
                path: paths.font_dir.join("../outside.ttf"),
                source_name: "outside.ttf".to_string(),
                sha256: String::new(),
                size: 0,
                family: None,
                style: None,
            }],
        },
    );
    manifest.save(&paths.manifest_file).unwrap();

    let mut config = Config::default();
    config.settings.refresh_cache = false;
    let mut installer = Installer::new(&paths, &config, Options::default()).unwrap();
    let summary = installer.remove(&["evil".to_string()]).unwrap();

    assert_eq!(summary.removed, 1);
    assert!(outside.is_file());
    assert!(
        Manifest::load(&paths.manifest_file)
            .unwrap()
            .entries
            .is_empty()
    );
}
