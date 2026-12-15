use std::{
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Component, Path, PathBuf},
};

use flate2::read::GzDecoder;
use globset::{GlobBuilder, GlobMatcher};
use log::{debug, warn};
use zip::ZipArchive;

use crate::{
    error::{Result, StyloError},
    font::{self, FontFormat, FontInfo},
    source::SourceKind,
    util::human_size,
};

/// Include/exclude glob filter applied to archive-relative font paths.
#[derive(Debug, Clone, Default)]
pub struct FileFilter {
    include: Vec<GlobMatcher>,
    exclude: Vec<GlobMatcher>,
    include_raw: Vec<String>,
    exclude_raw: Vec<String>,
}

impl FileFilter {
    pub fn new(includes: &[String], excludes: &[String]) -> Result<Self> {
        let include = compile(includes)?;
        let exclude = compile(excludes)?;
        Ok(Self {
            include,
            exclude,
            include_raw: includes.to_vec(),
            exclude_raw: excludes.to_vec(),
        })
    }

    /// A file is selected when it matches at least one include pattern (or
    /// there are no includes) and no exclude pattern.
    ///
    /// Patterns without a slash are also matched against the bare file name,
    /// so `*.ttf` works for fonts nested inside an archive.
    pub fn matches(&self, relative: &Path) -> bool {
        let path = relative.to_string_lossy().replace('\\', "/");
        let name = relative
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();

        let included = self.include.is_empty()
            || self
                .include
                .iter()
                .any(|glob| glob.is_match(&path) || glob.is_match(&name));
        let excluded = self
            .exclude
            .iter()
            .any(|glob| glob.is_match(&path) || glob.is_match(&name));

        included && !excluded
    }

    pub fn describe(&self) -> String {
        if self.include_raw.is_empty() {
            "all font files".to_string()
        } else {
            let mut description = self.include_raw.join(", ");
            if !self.exclude_raw.is_empty() {
                description.push_str("; excluding ");
                description.push_str(&self.exclude_raw.join(", "));
            }
            description
        }
    }
}

fn compile(patterns: &[String]) -> Result<Vec<GlobMatcher>> {
    patterns
        .iter()
        .map(|pattern| {
            GlobBuilder::new(pattern)
                .literal_separator(true)
                .case_insensitive(true)
                .build()
                .map(|glob| glob.compile_matcher())
                .map_err(|error| {
                    StyloError::Config(format!("invalid glob pattern `{pattern}`: {error}"))
                })
        })
        .collect()
}

/// Maximum total uncompressed size accepted from one archive (512 MiB).
pub const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;

/// A font extracted (or copied) into a temporary working directory.
#[derive(Debug, Clone)]
pub struct ExtractedFont {
    pub path: PathBuf,
    /// Path relative to the archive root (or the bare file name for a raw font).
    pub relative: PathBuf,
    pub format: FontFormat,
    pub info: FontInfo,
}

/// Extract every selected font from `archive` into `work_dir`.
///
/// Zip-slip and symlink attacks are rejected, and the total uncompressed size
/// is capped by `max_bytes`.
pub fn extract_fonts(
    kind: SourceKind,
    archive: &Path,
    work_dir: &Path,
    filter: &FileFilter,
    max_bytes: u64,
    entry_name: &str,
) -> Result<Vec<ExtractedFont>> {
    fs::create_dir_all(work_dir).map_err(|error| StyloError::write(work_dir, error))?;

    let mut fonts = match kind {
        SourceKind::Font(format) => extract_single(archive, work_dir, filter, format, max_bytes)?,
        SourceKind::Zip => extract_zip(archive, work_dir, filter, max_bytes)?,
        SourceKind::TarGz => extract_tar_gz(archive, work_dir, filter, max_bytes)?,
        SourceKind::Unknown => {
            return Err(StyloError::Unsupported(
                "unknown source type; expected a font, .zip, or .tar.gz".to_string(),
            ));
        }
    };

    fonts.sort_by(|left, right| left.relative.cmp(&right.relative));
    fonts.dedup_by(|left, right| left.relative == right.relative);

    if fonts.is_empty() {
        return Err(StyloError::NoFonts {
            entry: entry_name.to_string(),
            filters: filter.describe(),
        });
    }

    Ok(fonts)
}

fn extract_single(
    archive: &Path,
    work_dir: &Path,
    filter: &FileFilter,
    format: FontFormat,
    max_bytes: u64,
) -> Result<Vec<ExtractedFont>> {
    let file_name = archive
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("font.{}", format.extension())));

    if !filter.matches(&file_name) {
        return Ok(Vec::new());
    }

    let size = fs::metadata(archive)
        .map_err(|error| StyloError::read(archive, error))?
        .len();
    if size > max_bytes {
        return Err(StyloError::Archive(format!(
            "`{}` is {} which exceeds the configured limit of {}",
            archive.display(),
            human_size(size),
            human_size(max_bytes)
        )));
    }

    let destination = work_dir.join(&file_name);
    fs::copy(archive, &destination).map_err(|error| StyloError::write(&destination, error))?;

    let info = font::inspect(&destination, format);
    debug!(
        "using {} ({})",
        font::display_name(&info, &destination),
        format.label()
    );

    Ok(vec![ExtractedFont {
        path: destination,
        relative: file_name,
        format,
        info,
    }])
}

fn extract_zip(
    archive: &Path,
    work_dir: &Path,
    filter: &FileFilter,
    max_bytes: u64,
) -> Result<Vec<ExtractedFont>> {
    let file = File::open(archive).map_err(|error| StyloError::read(archive, error))?;
    let mut zip = ZipArchive::new(file).map_err(|error| StyloError::Archive(error.to_string()))?;
    let mut fonts = Vec::new();
    let mut total = 0_u64;

    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| StyloError::Archive(error.to_string()))?;

        if !entry.is_file() || entry.is_symlink() {
            continue;
        }

        let Some(relative) = entry.enclosed_name() else {
            warn!(
                "skipping unsafe path in zip archive: {}",
                entry.name().unwrap_or_default()
            );
            continue;
        };

        if is_metadata(&relative) {
            continue;
        }

        let Some(format) = FontFormat::from_path(&relative) else {
            continue;
        };
        if !filter.matches(&relative) {
            debug!("skipping filtered archive member {}", relative.display());
            continue;
        }

        let destination = work_dir.join(&relative);
        create_parent(&destination)?;

        let remaining = max_bytes.saturating_sub(total);
        let mut output =
            File::create(&destination).map_err(|error| StyloError::write(&destination, error))?;
        let mut limited = entry.by_ref().take(remaining.saturating_add(1));
        let copied = io::copy(&mut limited, &mut output)
            .map_err(|error| StyloError::write(&destination, error))?;

        if copied > remaining {
            let _ = fs::remove_file(&destination);
            return Err(StyloError::Archive(format!(
                "archive expands past the configured limit of {}",
                human_size(max_bytes)
            )));
        }
        total += copied;

        if copied == 0 {
            warn!("skipping empty font file {}", relative.display());
            let _ = fs::remove_file(&destination);
            continue;
        }

        let info = font::inspect(&destination, format);
        debug!(
            "extracted {} ({})",
            font::display_name(&info, &destination),
            format.label()
        );
        fonts.push(ExtractedFont {
            path: destination,
            relative,
            format,
            info,
        });
    }

    Ok(fonts)
}

fn extract_tar_gz(
    archive: &Path,
    work_dir: &Path,
    filter: &FileFilter,
    max_bytes: u64,
) -> Result<Vec<ExtractedFont>> {
    let file = File::open(archive).map_err(|error| StyloError::read(archive, error))?;
    let decoder = GzDecoder::new(BufReader::new(file));
    let mut tar = tar::Archive::new(decoder);
    let mut fonts = Vec::new();
    let mut total = 0_u64;

    let entries = tar
        .entries()
        .map_err(|error| StyloError::Archive(error.to_string()))?;

    for entry in entries {
        let mut entry = entry.map_err(|error| StyloError::Archive(error.to_string()))?;

        if !entry.header().entry_type().is_file() {
            continue;
        }

        let path = entry
            .path()
            .map_err(|error| StyloError::Archive(error.to_string()))?;
        let Some(relative) = safe_relative(&path) else {
            warn!("skipping unsafe path in tar archive: {}", path.display());
            continue;
        };

        if is_metadata(&relative) {
            continue;
        }

        let Some(format) = FontFormat::from_path(&relative) else {
            continue;
        };
        if !filter.matches(&relative) {
            debug!("skipping filtered archive member {}", relative.display());
            continue;
        }

        let destination = work_dir.join(&relative);
        create_parent(&destination)?;

        let remaining = max_bytes.saturating_sub(total);
        let mut output =
            File::create(&destination).map_err(|error| StyloError::write(&destination, error))?;
        let mut limited = (&mut entry).take(remaining.saturating_add(1));
        let copied = io::copy(&mut limited, &mut output)
            .map_err(|error| StyloError::write(&destination, error))?;

        if copied > remaining {
            let _ = fs::remove_file(&destination);
            return Err(StyloError::Archive(format!(
                "archive expands past the configured limit of {}",
                human_size(max_bytes)
            )));
        }
        total += copied;

        if copied == 0 {
            warn!("skipping empty font file {}", relative.display());
            let _ = fs::remove_file(&destination);
            continue;
        }

        let info = font::inspect(&destination, format);
        debug!(
            "extracted {} ({})",
            font::display_name(&info, &destination),
            format.label()
        );
        fonts.push(ExtractedFont {
            path: destination,
            relative,
            format,
            info,
        });
    }

    Ok(fonts)
}

fn create_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| StyloError::write(parent, error))?;
    }
    Ok(())
}

/// Keep only normal components, rejecting absolute paths and `..`.
fn safe_relative(path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        return None;
    }

    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }

    if relative.as_os_str().is_empty() {
        None
    } else {
        Some(relative)
    }
}

fn is_metadata(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .map(|part| part == "__MACOSX" || part.starts_with("._"))
            .unwrap_or(false)
    }) || path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name == ".DS_Store")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    fn fake_font() -> Vec<u8> {
        let mut bytes = b"\x00\x01\x00\x00".to_vec();
        bytes.extend_from_slice(b"fake font payload");
        bytes
    }

    #[test]
    fn extracts_fonts_from_zip() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("fonts.zip");

        {
            let file = File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            zip.start_file("fonts/Regular.ttf", options).unwrap();
            zip.write_all(&fake_font()).unwrap();
            zip.start_file("README.md", options).unwrap();
            zip.write_all(b"not a font").unwrap();
            zip.finish().unwrap();
        }

        let work = directory.path().join("work");
        let filter = FileFilter::new(&["**/*.ttf".to_string()], &[]).unwrap();
        let fonts = extract_fonts(
            SourceKind::Zip,
            &archive,
            &work,
            &filter,
            1024 * 1024,
            "demo",
        )
        .unwrap();

        assert_eq!(fonts.len(), 1);
        assert_eq!(fonts[0].relative, PathBuf::from("fonts/Regular.ttf"));
        assert!(fonts[0].path.is_file());
    }

    #[test]
    fn rejects_zip_slip() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("evil.zip");

        {
            let file = File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            zip.start_file("../evil.ttf", options).unwrap();
            zip.write_all(&fake_font()).unwrap();
            zip.finish().unwrap();
        }

        let work = directory.path().join("work");
        let filter = FileFilter::new(&[], &[]).unwrap();
        let error = extract_fonts(
            SourceKind::Zip,
            &archive,
            &work,
            &filter,
            1024 * 1024,
            "evil",
        )
        .unwrap_err();

        assert!(error.to_string().contains("no font files"));
    }

    #[test]
    fn respects_size_limit() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("big.zip");

        {
            let file = File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            zip.start_file("big.ttf", options).unwrap();
            zip.write_all(&fake_font()).unwrap();
            zip.finish().unwrap();
        }

        let work = directory.path().join("work");
        let filter = FileFilter::new(&[], &[]).unwrap();
        let error = extract_fonts(SourceKind::Zip, &archive, &work, &filter, 4, "big").unwrap_err();

        assert!(error.to_string().contains("expands past"));
    }

    #[test]
    fn includes_and_excludes() {
        let filter = FileFilter::new(
            &["**/*.ttf".to_string(), "*.otf".to_string()],
            &["**/Italic*".to_string()],
        )
        .unwrap();

        assert!(filter.matches(Path::new("fonts/ttf/Regular.ttf")));
        assert!(filter.matches(Path::new("Regular.otf")));
        assert!(filter.matches(Path::new("Regular.ttf")));
        assert!(!filter.matches(Path::new("fonts/ttf/Italic.ttf")));
        assert!(!filter.matches(Path::new("README.md")));
    }

    #[test]
    fn empty_include_accepts_everything() {
        let filter = FileFilter::new(&[], &[]).unwrap();
        assert!(filter.matches(Path::new("anything.ttf")));
    }
}
