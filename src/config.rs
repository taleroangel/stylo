use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use globset::GlobBuilder;
use serde::{Deserialize, Serialize};

use crate::{
    error::{Result, StyloError},
    paths::{Paths, expand_config_path},
    source::Source,
};

/// Embedded example written by `stylo init`.
pub const EXAMPLE_CONFIG: &str = include_str!("../static/config.example.yaml");

/// Top-level configuration file (`~/.config/stylo/config.yaml` on Linux).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub settings: Settings,
    pub fonts: Vec<FontEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Override the platform user font directory.
    pub font_dir: Option<PathBuf>,
    /// Run the platform font cache refresh command after changes.
    pub refresh_cache: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_dir: None,
            refresh_cache: true,
        }
    }
}

/// One declarative font entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontEntry {
    pub name: String,
    /// URL, `file://` URL, or local path.
    pub source: String,
    /// Stable identifier used in the manifest. Defaults to a slug of `name`.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Arbitrary value; change it to force a reinstall.
    #[serde(default)]
    pub version: Option<String>,
    /// Expected SHA-256 of the downloaded file.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Include globs applied to archive-relative font paths.
    #[serde(default)]
    pub files: Vec<String>,
    /// Exclude globs applied after `files`.
    #[serde(default)]
    pub exclude: Vec<String>,
}

impl FontEntry {
    /// An enabled entry for a Google Fonts family, used by the ad-hoc
    /// `stylo install google:<Family>` shorthand.
    pub fn google(family: &str) -> Self {
        Self {
            name: family.to_string(),
            source: format!("google:{family}"),
            id: None,
            enabled: true,
            version: None,
            sha256: None,
            files: Vec::new(),
            exclude: Vec::new(),
        }
    }

    pub fn id(&self) -> Result<String> {
        match &self.id {
            Some(id) => {
                validate_id(id)?;
                Ok(id.clone())
            }
            None => Ok(slugify(&self.name)),
        }
    }

    pub fn normalized_sha256(&self) -> Option<String> {
        self.sha256.as_ref().map(|sha256| {
            sha256
                .trim()
                .trim_start_matches("sha256:")
                .to_ascii_lowercase()
        })
    }
}

fn default_true() -> bool {
    true
}

impl Config {
    /// Load and validate a config file.
    pub fn load(path: &Path) -> Result<Self> {
        match Self::load_optional(path)? {
            Some(config) => Ok(config),
            None => Err(StyloError::ConfigNotFound(path.to_path_buf())),
        }
    }

    /// Load a config if it exists. Missing files are not an error.
    pub fn load_optional(path: &Path) -> Result<Option<Self>> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(StyloError::read(path, error)),
        };

        let config: Self =
            serde_yaml_ng::from_str(&text).map_err(|error| StyloError::yaml(path, error))?;
        config.validate()?;
        Ok(Some(config))
    }

    pub fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();

        for entry in &self.fonts {
            if entry.name.trim().is_empty() {
                return Err(StyloError::Config(
                    "font entries must have a non-empty `name`".to_string(),
                ));
            }

            let id = entry.id()?;
            if !ids.insert(id.clone()) {
                return Err(StyloError::Config(format!(
                    "duplicate font id `{id}`; set a unique `id` on one of the entries"
                )));
            }

            Source::parse(&entry.source)?;

            for pattern in entry.files.iter().chain(entry.exclude.iter()) {
                GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .case_insensitive(true)
                    .build()
                    .map_err(|error| {
                        StyloError::Config(format!(
                            "invalid glob `{pattern}` in font `{}`: {error}",
                            entry.name
                        ))
                    })?;
            }

            if let Some(sha256) = &entry.sha256 {
                let sha256 = sha256.trim().trim_start_matches("sha256:");
                if sha256.len() != 64 || !sha256.chars().all(|ch| ch.is_ascii_hexdigit()) {
                    return Err(StyloError::Config(format!(
                        "`sha256` for `{}` must be 64 hexadecimal characters",
                        entry.name
                    )));
                }
            }
        }

        if let Some(font_dir) = &self.settings.font_dir
            && font_dir.as_os_str().is_empty()
        {
            return Err(StyloError::Config(
                "`settings.font_dir` cannot be empty".to_string(),
            ));
        }

        Ok(())
    }

    pub fn enabled_entries(&self) -> Vec<FontEntry> {
        self.fonts
            .iter()
            .filter(|entry| entry.enabled)
            .cloned()
            .collect()
    }

    /// Resolve user selectors (name, id, or case-insensitive match) to entries.
    pub fn find_entries(&self, selectors: &[String]) -> Result<Vec<FontEntry>> {
        let entries: Vec<(String, &FontEntry)> = self
            .fonts
            .iter()
            .map(|entry| (entry.id().unwrap_or_default(), entry))
            .collect();

        let mut found = Vec::new();
        let mut seen = HashSet::new();

        for selector in selectors {
            let matches: Vec<&FontEntry> = entries
                .iter()
                .filter(|(id, entry)| {
                    id == selector
                        || entry.name == *selector
                        || entry.name.eq_ignore_ascii_case(selector)
                        || id.eq_ignore_ascii_case(selector)
                })
                .map(|(_, entry)| *entry)
                .collect();

            if matches.is_empty() {
                return Err(StyloError::UnknownEntry(selector.clone()));
            }

            for entry in matches {
                let id = entry.id()?;
                if seen.insert(id) {
                    found.push(entry.clone());
                }
            }
        }

        Ok(found)
    }

    /// Font directory from config, or the platform default.
    pub fn effective_font_dir(&self, paths: &Paths) -> Result<PathBuf> {
        match &self.settings.font_dir {
            Some(dir) => expand_config_path(&dir.to_string_lossy(), &paths.home_dir),
            None => Ok(paths.font_dir.clone()),
        }
    }

    pub fn example() -> &'static str {
        EXAMPLE_CONFIG
    }
}

/// Turn a display name into a stable, filesystem-safe identifier.
pub fn slugify(input: &str) -> String {
    let mut output = String::new();
    let mut pending_dash = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            output.push(ch.to_ascii_lowercase());
            pending_dash = false;
        } else if !output.is_empty() && !pending_dash {
            output.push('-');
            pending_dash = true;
        }
    }

    while output.ends_with('-') {
        output.pop();
    }

    if output.is_empty() {
        "font".to_string()
    } else {
        output
    }
}

fn validate_id(id: &str) -> Result<()> {
    if id.is_empty() || id == "." || id == ".." {
        return Err(StyloError::Config(
            "font ids cannot be empty, `.` or `..`".to_string(),
        ));
    }
    if !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(StyloError::Config(format!(
            "font id `{id}` may only contain letters, digits, `.`, `-` and `_`"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(yaml: &str) -> Result<Config> {
        let config: Config = serde_yaml_ng::from_str(yaml).unwrap();
        config.validate()?;
        Ok(config)
    }

    #[test]
    fn slugifies_names() {
        assert_eq!(slugify("JetBrains Mono"), "jetbrains-mono");
        assert_eq!(slugify("  Fira  Code!! "), "fira-code");
        assert_eq!(slugify("日本語"), "font");
    }

    #[test]
    fn example_config_is_valid() {
        let config: Config = serde_yaml_ng::from_str(EXAMPLE_CONFIG).unwrap();
        config.validate().unwrap();
        assert!(!config.fonts.is_empty());
    }

    #[test]
    fn rejects_duplicate_ids() {
        let error = parse(
            r#"
fonts:
  - name: Same
    source: https://example.com/a.zip
  - name: Same
    source: https://example.com/b.zip
"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("duplicate font id"));
    }

    #[test]
    fn accepts_valid_config() {
        let config = parse(
            r#"
settings:
  refresh_cache: false
fonts:
  - name: JetBrains Mono
    source: https://example.com/JetBrainsMono.zip
    files: ["fonts/ttf/*.ttf"]
    sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
"#,
        )
        .unwrap();

        assert_eq!(config.fonts.len(), 1);
        assert_eq!(config.fonts[0].id().unwrap(), "jetbrains-mono");
        assert!(!config.settings.refresh_cache);
    }

    #[test]
    fn rejects_unknown_keys() {
        let error: serde_yaml_ng::Error = serde_yaml_ng::from_str::<Config>(
            r#"
fonts:
  - name: Bad
    source: https://example.com/a.zip
    typo: true
"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn finds_entries_by_name_or_id() {
        let config = parse(
            r#"
fonts:
  - name: JetBrains Mono
    source: https://example.com/a.zip
  - name: Fira Code
    source: https://example.com/b.zip
"#,
        )
        .unwrap();

        assert_eq!(
            config
                .find_entries(&["fira-code".to_string()])
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            config
                .find_entries(&["JetBrains Mono".to_string()])
                .unwrap()
                .len(),
            1
        );
        assert!(config.find_entries(&["missing".to_string()]).is_err());
    }
}
