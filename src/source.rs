use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use percent_encoding::percent_decode_str;
use url::Url;

use crate::{
    error::{Result, StyloError},
    font::FontFormat,
    paths::expand_path,
};

/// Where a font/archive comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Http(Url),
    Local(PathBuf),
    /// Shorthand for a family in the `google/fonts` repository,
    /// e.g. `google:Bitcount` or `google:JetBrains Mono`.
    Google(String),
}

impl Source {
    /// Parse an http(s) URL, a `file://` URL, or a local path.
    pub fn parse(raw: &str) -> Result<Self> {
        Self::parse_inner(raw, None)
    }

    /// Like [`Source::parse`], but relative local paths are resolved against
    /// `home` instead of the process working directory.
    pub fn parse_with_home(raw: &str, home: &Path) -> Result<Self> {
        Self::parse_inner(raw, Some(home))
    }

    fn parse_inner(raw: &str, home: Option<&Path>) -> Result<Self> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(StyloError::InvalidSource {
                value: raw.to_string(),
                message: "source cannot be empty".to_string(),
            });
        }

        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("google:") {
            let family = raw["google:".len()..].trim();
            if family.is_empty() || google_slug(family).is_empty() {
                return Err(StyloError::InvalidSource {
                    value: raw.to_string(),
                    message: "expected a family name after `google:`, e.g. `google:Bitcount`"
                        .to_string(),
                });
            }
            return Ok(Self::Google(family.to_string()));
        }
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let url = Url::parse(raw).map_err(|error| StyloError::InvalidSource {
                value: raw.to_string(),
                message: error.to_string(),
            })?;
            return Ok(Self::Http(url));
        }

        if lower.starts_with("file:") {
            let url = Url::parse(raw).map_err(|error| StyloError::InvalidSource {
                value: raw.to_string(),
                message: error.to_string(),
            })?;
            let path = url.to_file_path().map_err(|_| StyloError::InvalidSource {
                value: raw.to_string(),
                message: "file URL cannot be converted to a path".to_string(),
            })?;
            return Ok(Self::Local(path));
        }

        if let Some((scheme, _)) = raw.split_once("://") {
            return Err(StyloError::InvalidSource {
                value: raw.to_string(),
                message: format!("unsupported URL scheme `{scheme}`"),
            });
        }

        let path = expand_path(raw)?;
        let path = match home {
            Some(home) if path.is_relative() => home.join(path),
            _ => path,
        };
        Ok(Self::Local(path))
    }

    pub fn display(&self) -> String {
        match self {
            Self::Http(url) => url.to_string(),
            Self::Local(path) => path.display().to_string(),
            Self::Google(family) => format!("google:{family}"),
        }
    }

    /// Last path component, if any.
    pub fn file_name(&self) -> Option<String> {
        match self {
            Self::Local(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            Self::Http(url) => url
                .path_segments()
                .and_then(|mut segments| segments.rfind(|segment| !segment.is_empty()))
                .map(|segment| percent_decode_str(segment).decode_utf8_lossy().into_owned()),
            Self::Google(family) => Some(format!("{}.zip", google_slug(family))),
        }
    }

    pub fn validate_local(&self) -> Result<()> {
        if let Self::Local(path) = self
            && !path.is_file()
        {
            return Err(StyloError::InvalidSource {
                value: path.display().to_string(),
                message: "local source does not exist or is not a file".to_string(),
            });
        }
        Ok(())
    }
}

/// Directory name of a family in the `google/fonts` repository:
/// lowercased, with spaces and other non-alphanumerics removed
/// (`JetBrains Mono` -> `jetbrainsmono`).
pub fn google_slug(family: &str) -> String {
    family
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// What the downloaded file turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Font(FontFormat),
    Zip,
    TarGz,
    Unknown,
}

impl SourceKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".tar.gz") || name.ends_with(".tgz") || name.ends_with(".tar.gzip") {
            return Some(Self::TarGz);
        }

        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "zip" => Some(Self::Zip),
            "gz" => Some(Self::TarGz),
            _ => FontFormat::from_extension(&extension).map(Self::Font),
        }
    }

    /// Magic bytes are authoritative; extensions are a fallback for files
    /// with unusual or missing names.
    pub fn from_magic(path: &Path) -> Result<Option<Self>> {
        let mut file = File::open(path).map_err(|e| StyloError::read(path, e))?;
        let mut bytes = [0_u8; 16];
        let read = file
            .read(&mut bytes)
            .map_err(|e| StyloError::read(path, e))?;
        let bytes = &bytes[..read];

        if bytes.starts_with(b"PK\x03\x04")
            || bytes.starts_with(b"PK\x05\x06")
            || bytes.starts_with(b"PK\x07\x08")
        {
            return Ok(Some(Self::Zip));
        }
        if bytes.starts_with(&[0x1f, 0x8b]) {
            return Ok(Some(Self::TarGz));
        }
        if let Some(format) = FontFormat::from_magic(bytes) {
            return Ok(Some(Self::Font(format)));
        }

        Ok(None)
    }

    pub fn from_content_type(content_type: &str) -> Option<Self> {
        if let Some(format) = FontFormat::from_content_type(content_type) {
            return Some(Self::Font(format));
        }

        let content_type = content_type
            .split(';')
            .next()
            .unwrap_or(content_type)
            .trim()
            .to_ascii_lowercase();
        match content_type.as_str() {
            "application/zip" | "application/x-zip-compressed" => Some(Self::Zip),
            "application/gzip" | "application/x-gzip" | "application/x-tar" => Some(Self::TarGz),
            _ => None,
        }
    }

    pub fn resolve(path: &Path, content_type: Option<&str>) -> Result<Self> {
        if let Some(kind) = Self::from_magic(path)? {
            return Ok(kind);
        }
        if let Some(kind) = Self::from_path(path) {
            return Ok(kind);
        }
        if let Some(content_type) = content_type
            && let Some(kind) = Self::from_content_type(content_type)
        {
            return Ok(kind);
        }

        Err(StyloError::Unsupported(format!(
            "could not detect the type of `{}` (content-type: {})",
            path.display(),
            content_type.unwrap_or("unknown")
        )))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Font(format) => format.label(),
            Self::Zip => "ZIP archive",
            Self::TarGz => "tar.gz archive",
            Self::Unknown => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls_and_paths() {
        assert!(matches!(
            Source::parse("https://example.com/font.zip").unwrap(),
            Source::Http(_)
        ));
        assert_eq!(
            Source::parse("google:Bitcount").unwrap(),
            Source::Google("Bitcount".to_string())
        );
        assert_eq!(
            Source::parse("google:JetBrains Mono").unwrap(),
            Source::Google("JetBrains Mono".to_string())
        );
        assert!(Source::parse("google:").is_err());
        assert!(Source::parse("google:!!!").is_err());
        assert_eq!(
            Source::parse_with_home("google:Bitcount", Path::new("/home/demo")).unwrap(),
            Source::Google("Bitcount".to_string())
        );
        assert_eq!(google_slug("JetBrains Mono"), "jetbrainsmono");
        assert!(matches!(
            Source::parse("file:///tmp/font.ttf").unwrap(),
            Source::Local(_)
        ));
        assert!(matches!(
            Source::parse("/tmp/font.ttf").unwrap(),
            Source::Local(_)
        ));
        assert!(Source::parse("ftp://example.com/font.ttf").is_err());
    }

    #[test]
    fn file_names_come_from_urls() {
        let source = Source::parse("https://example.com/fonts/My%20Font.zip?download=1").unwrap();
        assert_eq!(source.file_name().as_deref(), Some("My Font.zip"));
    }

    #[test]
    fn relative_local_paths_use_the_home_directory() {
        let source = Source::parse_with_home("fonts/Local.ttf", Path::new("/home/demo")).unwrap();
        assert_eq!(
            source,
            Source::Local(PathBuf::from("/home/demo/fonts/Local.ttf"))
        );

        // Absolute paths are kept as-is.
        let source =
            Source::parse_with_home("/opt/fonts/Local.ttf", Path::new("/home/demo")).unwrap();
        assert_eq!(source, Source::Local(PathBuf::from("/opt/fonts/Local.ttf")));
    }

    #[test]
    fn detects_archive_extensions() {
        assert_eq!(
            SourceKind::from_path(Path::new("fonts.tar.gz")),
            Some(SourceKind::TarGz)
        );
        assert_eq!(
            SourceKind::from_path(Path::new("fonts.ZIP")),
            Some(SourceKind::Zip)
        );
        assert_eq!(
            SourceKind::from_path(Path::new("Font.OTF")),
            Some(SourceKind::Font(FontFormat::Otf))
        );
    }
}
