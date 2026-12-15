use std::{fs, path::Path};

use log::debug;
use serde::{Deserialize, Serialize};

/// Font formats that can be installed as system fonts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FontFormat {
    Ttf,
    Otf,
    Otb,
    Ttc,
    Otc,
}

impl FontFormat {
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Self::from_extension(&extension)
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "ttf" => Some(Self::Ttf),
            "otf" => Some(Self::Otf),
            "otb" => Some(Self::Otb),
            "ttc" => Some(Self::Ttc),
            "otc" => Some(Self::Otc),
            _ => None,
        }
    }

    /// Detect a font from its sfnt magic bytes.
    pub fn from_magic(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 4 {
            return None;
        }
        if bytes.starts_with(b"ttcf") {
            Some(Self::Ttc)
        } else if bytes.starts_with(b"OTTO") {
            // OpenType and OpenType Bitmap both use the OTTO signature.
            // The extension, when present, distinguishes .otf from .otb.
            Some(Self::Otf)
        } else if bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
            || bytes.starts_with(b"true")
            || bytes.starts_with(b"typ1")
        {
            Some(Self::Ttf)
        } else {
            None
        }
    }

    pub fn from_content_type(content_type: &str) -> Option<Self> {
        let content_type = content_type
            .split(';')
            .next()
            .unwrap_or(content_type)
            .trim()
            .to_ascii_lowercase();
        match content_type.as_str() {
            "font/ttf" | "application/x-font-ttf" | "application/font-sfnt" => Some(Self::Ttf),
            "font/otf" | "application/x-font-opentype" | "application/vnd.ms-opentype" => {
                Some(Self::Otf)
            }
            "font/collection" => Some(Self::Ttc),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Ttf => "ttf",
            Self::Otf => "otf",
            Self::Otb => "otb",
            Self::Ttc => "ttc",
            Self::Otc => "otc",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ttf => "TrueType",
            Self::Otf => "OpenType",
            Self::Otb => "OpenType Bitmap",
            Self::Ttc => "TrueType Collection",
            Self::Otc => "OpenType Collection",
        }
    }
}

/// Metadata extracted from a font file. Best effort: unparseable fonts are
/// still installed, they just lack a family/style label.
#[derive(Debug, Clone, Default)]
pub struct FontInfo {
    pub family: Option<String>,
    pub style: Option<String>,
    pub faces: Option<u32>,
}

/// Read family/style metadata with `ttf-parser`.
pub fn inspect(path: &Path, format: FontFormat) -> FontInfo {
    let mut info = FontInfo::default();
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(error) => {
            debug!("could not read font {}: {error}", path.display());
            return info;
        }
    };

    if format == FontFormat::Ttc || data.starts_with(b"ttcf") {
        info.faces = ttf_parser::fonts_in_collection(&data);
    }

    match ttf_parser::Face::parse(&data, 0) {
        Ok(face) => {
            info.family = name_string(&face, ttf_parser::name_id::TYPOGRAPHIC_FAMILY)
                .or_else(|| name_string(&face, ttf_parser::name_id::FAMILY));
            info.style = name_string(&face, ttf_parser::name_id::TYPOGRAPHIC_SUBFAMILY)
                .or_else(|| name_string(&face, ttf_parser::name_id::SUBFAMILY));
        }
        Err(error) => {
            debug!(
                "could not parse font metadata for {} ({format:?}): {error}",
                path.display()
            );
        }
    }

    info
}

fn name_string(face: &ttf_parser::Face<'_>, name_id: u16) -> Option<String> {
    // ttf-parser can only decode Unicode name records. Fonts often list a
    // legacy Macintosh record first, so keep looking until one decodes. Prefer
    // English Windows records, then Unicode-platform records, then anything.
    let mut unicode_platform = None;
    let mut fallback = None;

    for name in face
        .names()
        .into_iter()
        .filter(|name| name.name_id == name_id)
    {
        let Some(value) = name.to_string() else {
            continue;
        };

        if name.platform_id == ttf_parser::PlatformId::Windows && name.language_id == 0x0409 {
            return Some(value);
        } else if name.platform_id == ttf_parser::PlatformId::Unicode {
            unicode_platform.get_or_insert(value);
        } else {
            fallback.get_or_insert(value);
        }
    }

    unicode_platform.or(fallback)
}

/// A human label for a font file, e.g. `JetBrains Mono Bold`.
pub fn display_name(info: &FontInfo, fallback: &Path) -> String {
    match (&info.family, &info.style) {
        (Some(family), Some(style)) if !style.is_empty() => format!("{family} {style}"),
        (Some(family), _) => family.clone(),
        _ => fallback
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "font".to_string()),
    }
}

/// A destination file name guaranteed to end in the font's extension.
pub fn ensure_extension(name: &str, format: FontFormat) -> String {
    if FontFormat::from_path(Path::new(name)).is_some() {
        name.to_string()
    } else {
        format!("{name}.{}", format.extension())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_extensions_case_insensitively() {
        assert_eq!(
            FontFormat::from_path(Path::new("Example.OTF")),
            Some(FontFormat::Otf)
        );
        assert_eq!(
            FontFormat::from_path(Path::new("Example.otb")),
            Some(FontFormat::Otb)
        );
        assert_eq!(FontFormat::from_path(Path::new("Example.zip")), None);
    }

    #[test]
    fn detects_magic() {
        assert_eq!(
            FontFormat::from_magic(b"\x00\x01\x00\x00rest"),
            Some(FontFormat::Ttf)
        );
        assert_eq!(FontFormat::from_magic(b"OTTOrest"), Some(FontFormat::Otf));
        assert_eq!(FontFormat::from_magic(b"ttcfrest"), Some(FontFormat::Ttc));
        assert_eq!(FontFormat::from_magic(b"nope"), None);
    }

    #[test]
    fn adds_missing_extension() {
        assert_eq!(ensure_extension("font", FontFormat::Ttf), "font.ttf");
        assert_eq!(ensure_extension("font.otf", FontFormat::Otf), "font.otf");
    }
}
