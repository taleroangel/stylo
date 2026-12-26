use std::{
    fs,
    path::{Path, PathBuf},
};

use directories::{BaseDirs, ProjectDirs};

use crate::error::{Result, StyloError};

/// All XDG-derived locations used by stylo.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home_dir: PathBuf,
    pub config_file: PathBuf,
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
    pub state_dir: PathBuf,
    /// Platform default font directory (may be overridden by config).
    pub font_dir: PathBuf,
    pub manifest_file: PathBuf,
}

impl Paths {
    /// Resolve the platform directories.
    ///
    /// XDG environment variables (`XDG_CONFIG_HOME`, `XDG_CACHE_HOME`,
    /// `XDG_DATA_HOME`, `XDG_STATE_HOME`) take precedence on every platform,
    /// including macOS — where the `directories` crate would otherwise
    /// ignore them and use the native `~/Library/Application Support`
    /// locations. Only when a variable is unset (or empty/relative, which
    /// the XDG spec says to ignore) do we fall back to those platform
    /// defaults. On Linux the platform defaults already follow XDG, so the
    /// result is unchanged there.
    ///
    /// As a further fallback for macOS users who placed their config at the
    /// XDG default (`~/.config/stylo/config.yaml`) without setting
    /// `XDG_CONFIG_HOME`: if no config exists at the platform default but
    /// one does at the XDG default, the XDG location is used.
    pub fn discover(config_override: Option<&Path>) -> Result<Self> {
        let project = ProjectDirs::from("", "", "stylo").ok_or(StyloError::NoHome)?;
        let base = BaseDirs::new().ok_or(StyloError::NoHome)?;
        let home_dir = base.home_dir().to_path_buf();

        let cache_dir = xdg_app_dir(
            "XDG_CACHE_HOME",
            &home_dir,
            project.cache_dir().to_path_buf(),
        );
        let data_base_dir = xdg_dir_from(std::env::var("XDG_DATA_HOME").ok(), &home_dir)
            .unwrap_or_else(|| base.data_dir().to_path_buf());
        let data_dir = xdg_app_dir("XDG_DATA_HOME", &home_dir, project.data_dir().to_path_buf());
        let state_dir = xdg_app_dir(
            "XDG_STATE_HOME",
            &home_dir,
            project
                .state_dir()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| data_dir.clone()),
        );

        let xdg_config_home = xdg_dir_from(std::env::var("XDG_CONFIG_HOME").ok(), &home_dir);
        let (config_dir, default_config_file) = resolve_config_location(
            xdg_config_home,
            &home_dir,
            project.config_dir().to_path_buf(),
        );

        let config_file = match config_override {
            Some(path) => expand_path(&path.to_string_lossy())?,
            None => default_config_file,
        };

        let font_dir = default_font_dir(&home_dir, &data_base_dir);
        let manifest_file = state_dir.join("manifest.yaml");

        Ok(Self {
            home_dir,
            config_file,
            config_dir,
            cache_dir,
            data_dir,
            state_dir,
            font_dir,
            manifest_file,
        })
    }

    /// Explicit constructor, useful for tests.
    pub fn custom(
        home_dir: PathBuf,
        config_file: PathBuf,
        config_dir: PathBuf,
        cache_dir: PathBuf,
        data_dir: PathBuf,
        state_dir: PathBuf,
        font_dir: PathBuf,
    ) -> Self {
        let manifest_file = state_dir.join("manifest.yaml");
        Self {
            home_dir,
            config_file,
            config_dir,
            cache_dir,
            data_dir,
            state_dir,
            font_dir,
            manifest_file,
        }
    }

    pub fn ensure_config_parent(&self) -> Result<()> {
        let parent = self.config_file.parent().unwrap_or_else(|| Path::new("."));
        create_dir(parent)
    }

    pub fn ensure_install_dirs(&self, font_dir: &Path) -> Result<()> {
        create_dir(&self.cache_dir)?;
        create_dir(&self.data_dir)?;
        create_dir(&self.state_dir)?;
        create_dir(font_dir)
    }
}

fn create_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(|e| StyloError::write(path, e))
}

/// Expand `~` and environment variables without resolving relative paths.
pub fn expand_path(raw: &str) -> Result<PathBuf> {
    let expanded = shellexpand::full(raw)
        .map_err(|e| StyloError::Config(format!("failed to expand path `{raw}`: {e}")))?;
    Ok(PathBuf::from(expanded.as_ref()))
}

/// Expand a config path and resolve relative paths against the home directory.
pub fn expand_config_path(raw: &str, home: &Path) -> Result<PathBuf> {
    let path = expand_path(raw)?;
    Ok(crate::util::absolute_from_home(path, home))
}

/// Interpret an XDG `*_HOME` value per the XDG Base Directory spec: an
/// unset, empty, or relative value is ignored; a leading `~` is expanded
/// against the home directory.
fn xdg_dir_from(value: Option<String>, home: &Path) -> Option<PathBuf> {
    let value = value?;
    let value = value.trim();

    if value.is_empty() {
        return None;
    }
    if value == "~" {
        return Some(home.to_path_buf());
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return Some(home.join(rest));
    }

    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

/// `$<var>/stylo` when the XDG variable is usable, otherwise `fallback`
/// (the platform default from the `directories` crate).
fn xdg_app_dir_from(value: Option<String>, home: &Path, fallback: PathBuf) -> PathBuf {
    xdg_dir_from(value, home)
        .map(|dir| dir.join("stylo"))
        .unwrap_or(fallback)
}

fn xdg_app_dir(var: &str, home: &Path, fallback: PathBuf) -> PathBuf {
    xdg_app_dir_from(std::env::var(var).ok(), home, fallback)
}

/// Choose the default `(config_dir, config_file)` pair.
///
/// A usable `$XDG_CONFIG_HOME` always wins. Otherwise the platform default
/// wins, except that an existing config at the XDG default location
/// (`~/.config/stylo/config.yaml` — where macOS users following the docs
/// would put it, and the location Linux already resolves to) is preferred
/// over a missing platform config.
fn resolve_config_location(
    xdg_config_home: Option<PathBuf>,
    home: &Path,
    platform_config_dir: PathBuf,
) -> (PathBuf, PathBuf) {
    if let Some(base) = xdg_config_home {
        let config_dir = base.join("stylo");
        let config_file = config_dir.join("config.yaml");
        return (config_dir, config_file);
    }

    let platform_config_file = platform_config_dir.join("config.yaml");
    let xdg_config_dir = home.join(".config").join("stylo");
    let xdg_config_file = xdg_config_dir.join("config.yaml");

    if xdg_config_file != platform_config_file
        && !platform_config_file.exists()
        && xdg_config_file.exists()
    {
        (xdg_config_dir, xdg_config_file)
    } else {
        (platform_config_dir, platform_config_file)
    }
}

#[allow(unused_variables)]
fn default_font_dir(home: &Path, data_dir: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        // macOS discovers per-user fonts in ~/Library/Fonts regardless of
        // XDG variables, so the font directory stays platform-native there.
        home.join("Library").join("Fonts")
    }

    #[cfg(not(target_os = "macos"))]
    {
        // Linux and other Unix systems: fontconfig scans
        // $XDG_DATA_HOME/fonts (~/.local/share/fonts by default). The
        // argument is the XDG data base directory, not stylo's app-specific
        // `$XDG_DATA_HOME/stylo` directory.
        data_dir.join("fonts")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/home/tester")
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn default_font_dir_uses_data_base_directory() {
        let data_base = home().join(".local/share");
        assert_eq!(
            default_font_dir(&home(), &data_base),
            data_base.join("fonts")
        );
    }

    #[test]
    fn xdg_dir_from_accepts_absolute_paths() {
        assert_eq!(
            xdg_dir_from(Some("/opt/xdg/config".to_string()), &home()),
            Some(PathBuf::from("/opt/xdg/config"))
        );
    }

    #[test]
    fn xdg_dir_from_expands_tilde_against_home() {
        assert_eq!(xdg_dir_from(Some("~".to_string()), &home()), Some(home()));
        assert_eq!(
            xdg_dir_from(Some("~/my/config".to_string()), &home()),
            Some(home().join("my/config"))
        );
    }

    #[test]
    fn xdg_dir_from_ignores_unset_empty_and_relative_values() {
        assert_eq!(xdg_dir_from(None, &home()), None);
        assert_eq!(xdg_dir_from(Some(String::new()), &home()), None);
        assert_eq!(xdg_dir_from(Some("  ".to_string()), &home()), None);
        // The XDG spec requires absolute paths; relative ones are ignored
        // so resolution falls back to the platform/XDG-default location.
        assert_eq!(
            xdg_dir_from(Some("relative/config".to_string()), &home()),
            None
        );
    }

    #[test]
    fn xdg_app_dir_from_prefers_xdg_over_platform_default() {
        // Simulates macOS: the platform fallback is under Application
        // Support, but a set XDG variable must win over it.
        let platform = home()
            .join("Library")
            .join("Application Support")
            .join("stylo");
        assert_eq!(
            xdg_app_dir_from(
                Some("/opt/xdg/config".to_string()),
                &home(),
                platform.clone()
            ),
            PathBuf::from("/opt/xdg/config/stylo")
        );
        assert_eq!(xdg_app_dir_from(None, &home(), platform.clone()), platform);
    }

    #[test]
    fn resolve_config_location_prefers_xdg_config_home() {
        let platform = home()
            .join("Library")
            .join("Application Support")
            .join("stylo");
        let (dir, file) =
            resolve_config_location(Some(PathBuf::from("/opt/xdg/config")), &home(), platform);
        assert_eq!(dir, PathBuf::from("/opt/xdg/config/stylo"));
        assert_eq!(file, PathBuf::from("/opt/xdg/config/stylo/config.yaml"));
    }

    #[test]
    fn resolve_config_location_uses_xdg_default_when_platform_config_missing() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let home = root.join("home");
        let platform_dir = root.join("Library/Application Support/stylo");

        let xdg_file = home.join(".config/stylo/config.yaml");
        fs::create_dir_all(xdg_file.parent().unwrap()).unwrap();
        fs::write(&xdg_file, "fonts: []\n").unwrap();

        let (dir, file) = resolve_config_location(None, &home, platform_dir);
        assert_eq!(dir, home.join(".config/stylo"));
        assert_eq!(file, xdg_file);
    }

    #[test]
    fn resolve_config_location_keeps_platform_config_when_it_exists() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let home = root.join("home");
        let platform_dir = root.join("Library/Application Support/stylo");

        for file in [
            home.join(".config/stylo/config.yaml"),
            platform_dir.join("config.yaml"),
        ] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "fonts: []\n").unwrap();
        }

        let (dir, file) = resolve_config_location(None, &home, platform_dir.clone());
        assert_eq!(dir, platform_dir);
        assert_eq!(file, platform_dir.join("config.yaml"));
    }

    #[test]
    fn resolve_config_location_defaults_to_platform_when_neither_exists() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let home = root.join("home");
        let platform_dir = root.join("Library/Application Support/stylo");

        let (dir, file) = resolve_config_location(None, &home, platform_dir.clone());
        assert_eq!(dir, platform_dir);
        assert_eq!(file, platform_dir.join("config.yaml"));
    }
}
