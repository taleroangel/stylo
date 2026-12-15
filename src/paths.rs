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
    /// On Linux this follows XDG (`~/.config/stylo`, `~/.cache/stylo`, ...).
    /// On macOS the `directories` crate uses the native Application Support
    /// and Library locations.
    pub fn discover(config_override: Option<&Path>) -> Result<Self> {
        let project = ProjectDirs::from("", "", "stylo").ok_or(StyloError::NoHome)?;
        let base = BaseDirs::new().ok_or(StyloError::NoHome)?;

        let config_dir = project.config_dir().to_path_buf();
        let cache_dir = project.cache_dir().to_path_buf();
        let data_dir = project.data_dir().to_path_buf();
        let state_dir = project
            .state_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.clone());

        let config_file = match config_override {
            Some(path) => expand_path(&path.to_string_lossy())?,
            None => config_dir.join("config.yaml"),
        };

        let font_dir = default_font_dir(&base);
        let manifest_file = state_dir.join("manifest.yaml");

        Ok(Self {
            home_dir: base.home_dir().to_path_buf(),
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

fn default_font_dir(base: &BaseDirs) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        base.home_dir().join("Library").join("Fonts")
    }

    #[cfg(not(target_os = "macos"))]
    {
        // Linux and other Unix systems: fontconfig scans
        // $XDG_DATA_HOME/fonts (~/.local/share/fonts by default).
        base.data_dir().join("fonts")
    }
}
