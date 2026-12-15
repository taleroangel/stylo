use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    error::{Result, StyloError},
    util::human_size,
};

pub const MANIFEST_VERSION: u32 = 1;

/// Persistent record of everything stylo installed.
///
/// The manifest is the source of truth for removal: stylo only ever deletes
/// files listed here (and only when they live under the recorded font dir).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, InstalledEntry>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            version: MANIFEST_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledEntry {
    pub name: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    #[serde(default)]
    pub installed_at: String,
    /// Root used at install time; removal refuses paths outside it.
    #[serde(default)]
    pub font_dir: PathBuf,
    #[serde(default)]
    pub files: Vec<InstalledFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledFile {
    pub path: PathBuf,
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(StyloError::read(path, error)),
        };

        let manifest: Self =
            serde_yaml_ng::from_str(&text).map_err(|error| StyloError::yaml(path, error))?;

        if manifest.version > MANIFEST_VERSION {
            return Err(StyloError::Other(format!(
                "manifest {} was written by a newer version of stylo (format {})",
                path.display(),
                manifest.version
            )));
        }

        Ok(manifest)
    }

    /// Write the manifest atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> Result<()> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|e| StyloError::write(parent, e))?;

        let yaml = serde_yaml_ng::to_string(self).map_err(|e| StyloError::yaml(path, e))?;

        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|e| StyloError::write(path, e))?;
        temporary
            .write_all(yaml.as_bytes())
            .map_err(|e| StyloError::write(path, e))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|e| StyloError::write(path, e))?;
        temporary
            .persist(path)
            .map_err(|error| StyloError::write(path, error.error))?;

        Ok(())
    }

    pub fn total_size(&self) -> u64 {
        self.entries
            .values()
            .flat_map(|entry| entry.files.iter())
            .map(|file| file.size)
            .sum()
    }

    pub fn total_files(&self) -> usize {
        self.entries.values().map(|entry| entry.files.len()).sum()
    }

    pub fn summary(&self) -> String {
        format!(
            "{} font set(s), {} file(s), {}",
            self.entries.len(),
            self.total_files(),
            human_size(self.total_size())
        )
    }
}

fn default_version() -> u32 {
    MANIFEST_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_manifest_is_empty() {
        let directory = tempfile::tempdir().unwrap();
        let manifest = Manifest::load(&directory.path().join("manifest.yaml")).unwrap();
        assert!(manifest.entries.is_empty());
    }

    #[test]
    fn round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("manifest.yaml");

        let mut manifest = Manifest::default();
        manifest.entries.insert(
            "demo".to_string(),
            InstalledEntry {
                name: "Demo".to_string(),
                source: "https://example.com/demo.zip".to_string(),
                version: Some("1".to_string()),
                checksum: None,
                installed_at: "2026-01-01T00:00:00Z".to_string(),
                font_dir: PathBuf::from("/tmp/fonts"),
                files: vec![InstalledFile {
                    path: PathBuf::from("/tmp/fonts/Demo.ttf"),
                    source_name: "Demo.ttf".to_string(),
                    sha256: "abc".to_string(),
                    size: 42,
                    family: Some("Demo".to_string()),
                    style: Some("Regular".to_string()),
                }],
            },
        );

        manifest.save(&path).unwrap();
        let loaded = Manifest::load(&path).unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.total_files(), 1);
        assert_eq!(loaded.total_size(), 42);
    }
}
