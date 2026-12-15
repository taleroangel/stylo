use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
};

use log::{debug, error, info, warn};
use tempfile::Builder;

use crate::{
    archive::{self, FileFilter},
    config::{Config, FontEntry},
    download::Downloader,
    error::{Result, StyloError},
    font::{FontInfo, ensure_extension},
    manifest::{InstalledEntry, InstalledFile, Manifest},
    paths::Paths,
    source::Source,
    util::{hash_file, human_size, now_rfc3339, sanitize_file_name},
};

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub dry_run: bool,
    pub force: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Summary {
    pub installed: usize,
    pub updated: usize,
    pub skipped: usize,
    pub removed: usize,
    pub planned: usize,
    pub failed: usize,
}

impl Summary {
    pub fn merge(&mut self, other: Self) {
        self.installed += other.installed;
        self.updated += other.updated;
        self.skipped += other.skipped;
        self.removed += other.removed;
        self.planned += other.planned;
        self.failed += other.failed;
    }
}

enum Outcome {
    Installed,
    Updated,
    Skipped,
    Planned,
}

/// Coordinates download -> extraction -> staging -> manifest updates.
pub struct Installer<'a> {
    paths: &'a Paths,
    refresh_cache: bool,
    font_dir: PathBuf,
    manifest: Manifest,
    downloader: Downloader,
    options: Options,
    changed: bool,
}

impl<'a> Installer<'a> {
    pub fn new(paths: &'a Paths, config: &Config, options: Options) -> Result<Self> {
        let font_dir = config.effective_font_dir(paths)?;
        let manifest = Manifest::load(&paths.manifest_file)?;
        let downloader = Downloader::new()?;

        Ok(Self {
            paths,
            refresh_cache: config.settings.refresh_cache,
            font_dir,
            manifest,
            downloader,
            options,
            changed: false,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn font_dir(&self) -> &Path {
        &self.font_dir
    }

    /// Install (or update) every supplied entry.
    pub fn install(&mut self, entries: &[FontEntry]) -> Result<Summary> {
        self.prepare()?;
        let summary = self.install_entries(entries)?;
        self.finish()?;
        Ok(summary)
    }

    /// Reconcile the config with the manifest.
    ///
    /// When `prune` is true, entries that are no longer in the config (or are
    /// disabled) are removed. The caller is responsible for confirmation.
    pub fn sync(&mut self, entries: &[FontEntry], prune: bool) -> Result<Summary> {
        self.prepare()?;
        let mut summary = self.install_entries(entries)?;

        if prune {
            let desired: HashSet<String> =
                entries.iter().filter_map(|entry| entry.id().ok()).collect();
            let orphans: Vec<String> = self
                .manifest
                .entries
                .keys()
                .filter(|id| !desired.contains(*id))
                .cloned()
                .collect();

            if !orphans.is_empty() {
                info!(
                    "removing {} font set(s) that are no longer in the config",
                    orphans.len()
                );
                summary.merge(self.remove_entries(&orphans)?);
            }
        }

        self.finish()?;
        Ok(summary)
    }

    /// Remove the given manifest ids.
    pub fn remove(&mut self, ids: &[String]) -> Result<Summary> {
        let summary = self.remove_entries(ids)?;
        self.finish()?;
        Ok(summary)
    }

    /// Manifest entries that are not in the supplied desired set.
    pub fn orphans(&self, entries: &[FontEntry]) -> Vec<(String, String)> {
        let desired: HashSet<String> = entries.iter().filter_map(|entry| entry.id().ok()).collect();

        self.manifest
            .entries
            .iter()
            .filter(|(id, _)| !desired.contains(*id))
            .map(|(id, entry)| (id.clone(), entry.name.clone()))
            .collect()
    }

    fn prepare(&self) -> Result<()> {
        if self.options.dry_run {
            return Ok(());
        }
        self.paths.ensure_install_dirs(&self.font_dir)
    }

    fn install_entries(&mut self, entries: &[FontEntry]) -> Result<Summary> {
        let mut summary = Summary::default();

        for entry in entries {
            match self.install_entry(entry) {
                Ok(Outcome::Installed) => summary.installed += 1,
                Ok(Outcome::Updated) => summary.updated += 1,
                Ok(Outcome::Skipped) => summary.skipped += 1,
                Ok(Outcome::Planned) => summary.planned += 1,
                Err(error) => {
                    summary.failed += 1;
                    error!("failed to install `{}`: {error}", entry.name);
                }
            }
        }

        Ok(summary)
    }

    fn install_entry(&mut self, entry: &FontEntry) -> Result<Outcome> {
        let id = entry.id()?;
        let existing = self.manifest.entries.get(&id).cloned();

        if let Some(existing) = &existing
            && !self.options.force
            && self.is_up_to_date(entry, existing)
        {
            info!("`{}` is already installed", entry.name);
            return Ok(Outcome::Skipped);
        }

        let updating = existing.is_some();
        if self.options.dry_run {
            info!(
                "would {} `{}`",
                if updating { "update" } else { "install" },
                entry.name
            );
            return Ok(Outcome::Planned);
        }

        info!(
            "{} `{}`...",
            if updating { "updating" } else { "installing" },
            entry.name
        );

        let source = Source::parse_with_home(&entry.source, &self.paths.home_dir)?;
        source.validate_local()?;

        let temporary = Builder::new()
            .prefix("stylo-")
            .tempdir_in(&self.paths.cache_dir)
            .map_err(|error| StyloError::write(&self.paths.cache_dir, error))?;

        let download_dir = temporary.path().join("download");
        fs::create_dir_all(&download_dir)
            .map_err(|error| StyloError::write(&download_dir, error))?;

        let downloaded =
            self.downloader
                .fetch(&source, &download_dir, entry.normalized_sha256().as_deref())?;
        debug!(
            "downloaded {} as {} ({})",
            downloaded.file_name,
            downloaded.kind.label(),
            human_size(downloaded.size)
        );

        let extract_dir = temporary.path().join("extracted");
        let filter = FileFilter::new(&entry.files, &entry.exclude)?;
        let fonts = archive::extract_fonts(
            downloaded.kind,
            &downloaded.path,
            &extract_dir,
            &filter,
            archive::MAX_ARCHIVE_BYTES,
            &entry.name,
        )?;

        let staging = Builder::new()
            .prefix(".stylo-stage-")
            .tempdir_in(&self.font_dir)
            .map_err(|error| StyloError::write(&self.font_dir, error))?;

        let old_paths: HashSet<PathBuf> = existing
            .as_ref()
            .map(|installed| {
                installed
                    .files
                    .iter()
                    .map(|file| file.path.clone())
                    .collect()
            })
            .unwrap_or_default();
        let other_paths: HashSet<PathBuf> = self
            .manifest
            .entries
            .iter()
            .filter(|(other_id, _)| **other_id != id)
            .flat_map(|(_, installed)| installed.files.iter().map(|file| file.path.clone()))
            .collect();

        let mut planned = Vec::new();
        let mut used_destinations = HashSet::new();

        for (index, font_file) in fonts.iter().enumerate() {
            let base_name = font_file
                .relative
                .file_name()
                .and_then(|name| name.to_str())
                .map(sanitize_file_name)
                .unwrap_or_else(|| format!("font-{index}.{}", font_file.format.extension()));
            let base_name = ensure_extension(&base_name, font_file.format);

            let destination = choose_destination(
                &self.font_dir,
                &id,
                &base_name,
                &old_paths,
                &other_paths,
                &used_destinations,
            );
            used_destinations.insert(destination.clone());

            let staged = staging.path().join(format!("{index}-{base_name}"));
            fs::copy(&font_file.path, &staged)
                .map_err(|error| StyloError::read(&font_file.path, error))?;
            let size = fs::metadata(&staged)
                .map_err(|error| StyloError::read(&staged, error))?
                .len();
            let sha256 = hash_file(&staged)?;

            planned.push(StagedFile {
                staged,
                destination,
                source_name: base_name,
                sha256,
                size,
                info: font_file.info.clone(),
            });
        }

        // Everything is downloaded, extracted, and staged. Rename new files
        // over their destinations first, then drop old files that are no
        // longer part of the entry. This keeps a usable installation on disk
        // if a rename fails partway through.
        let new_paths: HashSet<PathBuf> = planned
            .iter()
            .map(|staged| staged.destination.clone())
            .collect();

        let mut installed_files = Vec::with_capacity(planned.len());
        for staged in planned {
            replace_file(&staged.staged, &staged.destination)?;
            installed_files.push(InstalledFile {
                path: staged.destination,
                source_name: staged.source_name,
                sha256: staged.sha256,
                size: staged.size,
                family: staged.info.family,
                style: staged.info.style,
            });
        }

        if let Some(existing) = &existing {
            for file in &existing.files {
                if new_paths.contains(&file.path) {
                    continue;
                }
                if file.path.exists()
                    && let Err(error) = fs::remove_file(&file.path)
                {
                    warn!("could not remove old file {}: {error}", file.path.display());
                }
            }
        }

        let installed = InstalledEntry {
            name: entry.name.clone(),
            source: entry.source.trim().to_string(),
            version: entry.version.clone(),
            checksum: entry.normalized_sha256(),
            installed_at: now_rfc3339(),
            font_dir: self.font_dir.clone(),
            files: installed_files,
        };
        let file_count = installed.files.len();
        self.manifest.entries.insert(id, installed);
        self.manifest.save(&self.paths.manifest_file)?;
        self.changed = true;

        info!(
            "{} `{}` ({} file(s))",
            if updating { "updated" } else { "installed" },
            entry.name,
            file_count
        );

        drop(staging);
        drop(temporary);

        Ok(if updating {
            Outcome::Updated
        } else {
            Outcome::Installed
        })
    }

    fn remove_entries(&mut self, ids: &[String]) -> Result<Summary> {
        let mut summary = Summary::default();

        for id in ids {
            match self.remove_entry(id) {
                Ok(true) => {
                    if self.options.dry_run {
                        summary.planned += 1;
                    } else {
                        summary.removed += 1;
                    }
                }
                Ok(false) => {
                    warn!("`{id}` is not installed");
                    summary.skipped += 1;
                }
                Err(error) => {
                    summary.failed += 1;
                    error!("failed to remove `{id}`: {error}");
                }
            }
        }

        Ok(summary)
    }

    fn remove_entry(&mut self, id: &str) -> Result<bool> {
        let Some(installed) = self.manifest.entries.get(id).cloned() else {
            return Ok(false);
        };

        if self.options.dry_run {
            info!("would remove `{}`", installed.name);
            return Ok(true);
        }

        let root = if installed.font_dir.as_os_str().is_empty() {
            self.font_dir.as_path()
        } else {
            installed.font_dir.as_path()
        };

        for file in &installed.files {
            let safe = file.path.starts_with(root)
                && !file
                    .path
                    .components()
                    .any(|component| component == Component::ParentDir);

            if !safe {
                warn!(
                    "refusing to remove `{}`: it is outside the recorded font directory `{}`",
                    file.path.display(),
                    root.display()
                );
                continue;
            }

            if !file.path.exists() {
                debug!("already missing: {}", file.path.display());
                continue;
            }

            if let Ok(actual) = hash_file(&file.path)
                && !file.sha256.is_empty()
                && actual != file.sha256
            {
                warn!(
                    "`{}` was modified since it was installed; removing it anyway",
                    file.path.display()
                );
            }

            if let Err(error) = fs::remove_file(&file.path) {
                warn!("could not remove `{}`: {error}", file.path.display());
            }
        }

        self.manifest.entries.remove(id);
        self.manifest.save(&self.paths.manifest_file)?;
        self.changed = true;
        info!("removed `{}`", installed.name);

        Ok(true)
    }

    fn is_up_to_date(&self, entry: &FontEntry, installed: &InstalledEntry) -> bool {
        installed.source == entry.source.trim()
            && installed.version == entry.version
            && installed.checksum == entry.normalized_sha256()
            && installed.font_dir == self.font_dir
            && !installed.files.is_empty()
            && installed.files.iter().all(|file| file.path.is_file())
    }

    fn finish(&mut self) -> Result<()> {
        if self.changed {
            refresh_font_cache(&self.font_dir, self.refresh_cache);
            self.changed = false;
        }
        Ok(())
    }
}

struct StagedFile {
    staged: PathBuf,
    destination: PathBuf,
    source_name: String,
    sha256: String,
    size: u64,
    info: FontInfo,
}

fn choose_destination(
    font_dir: &Path,
    id: &str,
    base_name: &str,
    old_paths: &HashSet<PathBuf>,
    other_paths: &HashSet<PathBuf>,
    used: &HashSet<PathBuf>,
) -> PathBuf {
    let preferred = font_dir.join(base_name);
    if is_available(&preferred, old_paths, other_paths, used) {
        return preferred;
    }

    let prefixed = font_dir.join(format!("{id}-{base_name}"));
    if is_available(&prefixed, old_paths, other_paths, used) {
        return prefixed;
    }

    let path = Path::new(base_name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("font");
    let extension = path.extension().and_then(|extension| extension.to_str());

    for index in 2..1000 {
        let candidate = match extension {
            Some(extension) => font_dir.join(format!("{id}-{stem}-{index}.{extension}")),
            None => font_dir.join(format!("{id}-{stem}-{index}")),
        };
        if is_available(&candidate, old_paths, other_paths, used) {
            return candidate;
        }
    }

    font_dir.join(format!("{id}-{stem}-{}", std::process::id()))
}

fn is_available(
    candidate: &Path,
    old_paths: &HashSet<PathBuf>,
    other_paths: &HashSet<PathBuf>,
    used: &HashSet<PathBuf>,
) -> bool {
    !used.contains(candidate)
        && !other_paths.contains(candidate)
        && (!candidate.exists() || old_paths.contains(candidate))
}

fn replace_file(source: &Path, destination: &Path) -> Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| StyloError::write(parent, error))?;
    }

    #[cfg(windows)]
    if destination.exists() {
        fs::remove_file(destination).map_err(|error| StyloError::write(destination, error))?;
    }

    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Cross-filesystem fallback (staging is normally on the same
            // filesystem, so this is rare).
            fs::copy(source, destination).map_err(|error| StyloError::write(destination, error))?;
            fs::remove_file(source).map_err(|error| StyloError::write(source, error))?;
            Ok(())
        }
    }
}

/// Ask the platform to notice newly installed or removed font files.
///
/// - Linux: `fc-cache -f <font_dir>` when fontconfig is available.
/// - macOS: `atsutil databases -removeUser` when the tool is available.
fn refresh_font_cache(font_dir: &Path, enabled: bool) {
    if !enabled {
        debug!("font cache refresh is disabled");
        return;
    }

    #[cfg(target_os = "linux")]
    {
        run("fc-cache", &["-f", &font_dir.to_string_lossy()]);
    }

    #[cfg(target_os = "macos")]
    {
        let _ = font_dir;
        run("atsutil", &["databases", "-removeUser"]);
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = font_dir;
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run(command: &str, args: &[&str]) {
    use std::process::Command;

    match Command::new(command).args(args).status() {
        Ok(status) if status.success() => {
            info!("refreshed the font cache with `{command}`");
        }
        Ok(status) => {
            warn!("`{command}` exited with status {status}");
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            debug!("`{command}` is not installed; skipping font cache refresh");
        }
        Err(error) => {
            warn!("could not run `{command}`: {error}");
        }
    }
}
