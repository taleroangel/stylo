use std::{
    fs::{self, File},
    io::{self, IsTerminal, Read, Write, stderr},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use log::{debug, info, warn};
use percent_encoding::percent_decode_str;
use reqwest::blocking::{Client, Response};
use reqwest::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use url::Url;

use serde::Deserialize;

use crate::{
    error::{Result, StyloError},
    font::{FontFormat, ensure_extension},
    source::{Source, SourceKind, google_slug},
    util::{hash_file, human_size, sanitize_file_name},
};

const TIMEOUT_SECS: u64 = 300;
const RETRIES: u32 = 2;
const USER_AGENT: &str = concat!("stylo/", env!("CARGO_PKG_VERSION"));

/// Downloads or copies a source into a temporary directory.
pub struct Downloader {
    client: Client,
    retries: u32,
}

#[derive(Debug)]
pub struct DownloadResult {
    pub path: PathBuf,
    pub file_name: String,
    pub kind: SourceKind,
    pub size: u64,
}

/// A downloaded or copied file before its type and checksum are resolved.
struct Fetched {
    path: PathBuf,
    file_name: String,
    content_type: Option<String>,
}

impl Downloader {
    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .user_agent(USER_AGENT)
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()
            .map_err(|error| StyloError::Download {
                url: "<client>".to_string(),
                message: error.to_string(),
            })?;

        Ok(Self {
            client,
            retries: RETRIES,
        })
    }

    pub fn fetch(
        &self,
        source: &Source,
        destination_dir: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<DownloadResult> {
        source.validate_local()?;
        fs::create_dir_all(destination_dir)
            .map_err(|error| StyloError::write(destination_dir, error))?;

        match source {
            Source::Google(family) => {
                let mut last_error = None;

                for attempt in 0..=self.retries {
                    let result = self
                        .fetch_google(family, destination_dir)
                        .and_then(|fetched| self.finalize(fetched, source, expected_sha256));

                    match result {
                        Ok(result) => return Ok(result),
                        Err(error) => {
                            let can_retry = attempt < self.retries && is_retryable(&error);
                            if !can_retry {
                                return Err(error);
                            }

                            let delay = Duration::from_millis(300 * 2_u64.pow(attempt.min(5)));
                            warn!(
                                "download failed (attempt {}/{}): {error}; retrying in {} ms",
                                attempt + 1,
                                self.retries + 1,
                                delay.as_millis()
                            );
                            thread::sleep(delay);
                            last_error = Some(error);
                        }
                    }
                }

                Err(last_error.unwrap_or_else(|| StyloError::Download {
                    url: source.display(),
                    message: "unknown download error".to_string(),
                }))
            }
            Source::Local(path) => {
                let fetched = self.fetch_local(path, destination_dir)?;
                self.finalize(fetched, source, expected_sha256)
            }
            Source::Http(url) => {
                let mut last_error = None;

                for attempt in 0..=self.retries {
                    let result = self
                        .fetch_http(url, source.file_name(), destination_dir)
                        .and_then(|fetched| self.finalize(fetched, source, expected_sha256));

                    match result {
                        Ok(result) => return Ok(result),
                        Err(error) => {
                            let can_retry = attempt < self.retries && is_retryable(&error);
                            if !can_retry {
                                return Err(error);
                            }

                            let delay = Duration::from_millis(300 * 2_u64.pow(attempt.min(5)));
                            warn!(
                                "download failed (attempt {}/{}): {error}; retrying in {} ms",
                                attempt + 1,
                                self.retries + 1,
                                delay.as_millis()
                            );
                            thread::sleep(delay);
                            last_error = Some(error);
                        }
                    }
                }

                Err(last_error.unwrap_or_else(|| StyloError::Download {
                    url: url.to_string(),
                    message: "unknown download error".to_string(),
                }))
            }
        }
    }

    fn fetch_http(
        &self,
        url: &Url,
        fallback_name: Option<String>,
        destination_dir: &Path,
    ) -> Result<Fetched> {
        let response =
            self.client
                .get(url.clone())
                .send()
                .map_err(|error| StyloError::Download {
                    url: url.to_string(),
                    message: error.to_string(),
                })?;

        if !response.status().is_success() {
            return Err(StyloError::HttpStatus {
                url: url.to_string(),
                status: response.status().as_u16(),
            });
        }

        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let total = response.content_length();

        let file_name = content_disposition_filename(&response)
            .or(fallback_name)
            .unwrap_or_else(|| "download".to_string());
        let file_name = sanitize_file_name(&file_name);
        let destination = unique_path(destination_dir, &file_name);

        let progress = progress_bar(&format!("Downloading {file_name}"), total);
        let reader = ProgressReader::new(response, progress.clone());
        let copied = copy_with_progress(reader, &destination, progress)?;

        info!("downloaded {file_name} ({})", human_size(copied));

        Ok(Fetched {
            path: destination,
            file_name,
            content_type,
        })
    }

    /// Resolve `google:<Family>` against the `google/fonts` repository on
    /// GitHub. A single `.ttf` (typically a variable font) is downloaded
    /// directly; several static faces are bundled into a zip so the usual
    /// extraction/filtering pipeline applies.
    fn fetch_google(&self, family: &str, destination_dir: &Path) -> Result<Fetched> {
        let slug = google_slug(family);
        let files = google_family_files(&self.client, &slug)?.ok_or_else(|| {
            StyloError::InvalidSource {
                value: format!("google:{family}"),
                message: format!(
                    "family `{family}` not found in google/fonts (looked in ofl/{slug}, apache/{slug}, ufl/{slug})"
                ),
            }
        })?;

        if files.len() == 1 {
            let file = &files[0];
            return self.fetch_http(&file.url()?, Some(file.name.clone()), destination_dir);
        }

        info!(
            "google:{family} has {} faces; bundling them into an archive",
            files.len()
        );
        let bundle_dir = destination_dir.join(format!(".{slug}-bundle"));
        fs::create_dir_all(&bundle_dir).map_err(|error| StyloError::write(&bundle_dir, error))?;

        let fetched = self.bundle_google_faces(&files, &bundle_dir, destination_dir, &slug);
        let _ = fs::remove_dir_all(&bundle_dir);
        fetched
    }

    fn bundle_google_faces(
        &self,
        files: &[GoogleFile],
        bundle_dir: &Path,
        destination_dir: &Path,
        slug: &str,
    ) -> Result<Fetched> {
        let mut downloaded = Vec::new();
        for file in files {
            let fetched = self.fetch_http(&file.url()?, Some(file.name.clone()), bundle_dir)?;
            downloaded.push(fetched.path);
        }

        let zip_name = format!("{slug}.zip");
        let zip_path = unique_path(destination_dir, &zip_name);
        {
            let archive =
                File::create(&zip_path).map_err(|error| StyloError::write(&zip_path, error))?;
            let mut writer = zip::ZipWriter::new(archive);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for path in &downloaded {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "font.ttf".to_string());
                writer
                    .start_file(&name, options)
                    .map_err(|error| StyloError::Archive(error.to_string()))?;
                let mut source_file =
                    File::open(path).map_err(|error| StyloError::read(path, error))?;
                io::copy(&mut source_file, &mut writer)
                    .map_err(|error| StyloError::write(&zip_path, error))?;
            }
            writer
                .finish()
                .map_err(|error| StyloError::Archive(error.to_string()))?;
        }

        Ok(Fetched {
            path: zip_path,
            file_name: zip_name,
            content_type: Some("application/zip".to_string()),
        })
    }

    fn fetch_local(&self, source: &Path, destination_dir: &Path) -> Result<Fetched> {
        let file_name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "font".to_string());
        let file_name = sanitize_file_name(&file_name);
        let destination = unique_path(destination_dir, &file_name);

        let total = fs::metadata(source)
            .map_err(|error| StyloError::read(source, error))?
            .len();
        let progress = progress_bar(&format!("Copying {file_name}"), Some(total));

        let source_file = File::open(source).map_err(|error| StyloError::read(source, error))?;
        let reader = ProgressReader::new(source_file, progress.clone());
        let copied = copy_with_progress(reader, &destination, progress)?;

        debug!("copied {file_name} ({})", human_size(copied));

        Ok(Fetched {
            path: destination,
            file_name,
            content_type: None,
        })
    }

    fn finalize(
        &self,
        fetched: Fetched,
        source: &Source,
        expected_sha256: Option<&str>,
    ) -> Result<DownloadResult> {
        let Fetched {
            mut path,
            mut file_name,
            content_type,
        } = fetched;

        let kind = SourceKind::resolve(&path, content_type.as_deref())?;

        if let SourceKind::Font(format) = kind
            && FontFormat::from_path(&path).is_none()
        {
            let renamed = path.with_extension(format.extension());
            fs::rename(&path, &renamed).map_err(|error| StyloError::write(&renamed, error))?;
            path = renamed;
            file_name = ensure_extension(&file_name, format);
        }

        let size = fs::metadata(&path)
            .map_err(|error| StyloError::read(&path, error))?
            .len();
        let sha256 = hash_file(&path)?;

        if let Some(expected) = expected_sha256 {
            let expected = expected
                .trim()
                .trim_start_matches("sha256:")
                .to_ascii_lowercase();
            if sha256 != expected {
                let _ = fs::remove_file(&path);
                return Err(StyloError::Checksum {
                    url: source.display(),
                    expected,
                    actual: sha256,
                });
            }
            debug!("verified checksum for {file_name}");
        }

        debug!(
            "resolved {} as {} ({})",
            file_name,
            kind.label(),
            human_size(size)
        );

        Ok(DownloadResult {
            path,
            file_name,
            kind,
            size,
        })
    }
}

/// Copy a reader into `destination` while updating a progress bar. A failed
/// copy removes the partial file.
fn copy_with_progress<R: Read>(
    mut reader: R,
    destination: &Path,
    progress: ProgressBar,
) -> Result<u64> {
    let mut file =
        File::create(destination).map_err(|error| StyloError::write(destination, error))?;

    let result = (|| -> Result<u64> {
        let copied = io::copy(&mut reader, &mut file)
            .map_err(|error| StyloError::write(destination, error))?;
        file.flush()
            .map_err(|error| StyloError::write(destination, error))?;
        Ok(copied)
    })();
    progress.finish_and_clear();

    match result {
        Ok(copied) => Ok(copied),
        Err(error) => {
            let _ = fs::remove_file(destination);
            Err(error)
        }
    }
}

fn is_retryable(error: &StyloError) -> bool {
    match error {
        StyloError::HttpStatus { status, .. } => *status >= 500 || *status == 429,
        StyloError::Download { .. } => true,
        _ => false,
    }
}

struct ProgressReader<R> {
    inner: R,
    progress: ProgressBar,
}

impl<R> ProgressReader<R> {
    fn new(inner: R, progress: ProgressBar) -> Self {
        Self { inner, progress }
    }
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if read > 0 {
            self.progress.inc(read as u64);
        }
        Ok(read)
    }
}

fn progress_bar(message: &str, total: Option<u64>) -> ProgressBar {
    let progress = match total {
        Some(total) => ProgressBar::new(total),
        None => ProgressBar::new_spinner(),
    };

    let template = if total.is_some() {
        "{spinner:.cyan} {msg} [{bar:40.cyan/blue}] {bytes}/{total_bytes} ({eta})"
    } else {
        "{spinner:.cyan} {msg} {bytes}"
    };

    progress.set_style(
        ProgressStyle::with_template(template)
            .expect("progress template is valid")
            .progress_chars("=>-"),
    );
    progress.set_message(message.to_string());

    if !stderr().is_terminal() {
        progress.set_draw_target(ProgressDrawTarget::hidden());
    }
    if total.is_none() {
        progress.enable_steady_tick(Duration::from_millis(120));
    }

    progress
}

fn content_disposition_filename(response: &Response) -> Option<String> {
    let value = response.headers().get(CONTENT_DISPOSITION)?.to_str().ok()?;

    for part in value.split(';') {
        let part = part.trim();
        let lower = part.to_ascii_lowercase();

        if lower.starts_with("filename*=") {
            let rest = part["filename*=".len()..].trim_matches('"');
            if let Some((_, encoded)) = rest.split_once("''") {
                return Some(percent_decode_str(encoded).decode_utf8_lossy().into_owned());
            }
        }

        if lower.starts_with("filename=") {
            return Some(
                part["filename=".len()..]
                    .trim()
                    .trim_matches('"')
                    .to_string(),
            );
        }
    }

    None
}

#[derive(Debug, Deserialize)]
struct RepoEntry {
    name: String,
    #[serde(default)]
    download_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GoogleFile {
    name: String,
    download_url: String,
}

impl GoogleFile {
    fn url(&self) -> Result<Url> {
        Url::parse(&self.download_url).map_err(|error| StyloError::Download {
            url: self.download_url.clone(),
            message: error.to_string(),
        })
    }
}

/// Font files in a repository listing, sorted by name. Directories (which
/// have no `download_url`) and non-font files are ignored.
fn font_files(entries: Vec<RepoEntry>) -> Vec<GoogleFile> {
    let mut files: Vec<GoogleFile> = entries
        .into_iter()
        .filter_map(|entry| {
            let lower = entry.name.to_ascii_lowercase();
            if lower.ends_with(".ttf") || lower.ends_with(".otf") {
                entry.download_url.map(|download_url| GoogleFile {
                    name: entry.name,
                    download_url,
                })
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|left, right| left.name.cmp(&right.name));
    files
}

/// Font files of a Google Fonts family in the `google/fonts` repo.
/// `Ok(None)` when the family does not exist in any license folder;
/// network and API errors are propagated.
fn google_family_files(client: &Client, slug: &str) -> Result<Option<Vec<GoogleFile>>> {
    for license in ["ofl", "apache", "ufl"] {
        let Some(entries) = list_repo_dir(client, &format!("{license}/{slug}"))? else {
            continue;
        };

        let mut files = font_files(entries);

        if files.is_empty() {
            // Many families keep static faces under a `static/` subdirectory.
            if let Some(entries) = list_repo_dir(client, &format!("{license}/{slug}/static"))? {
                files = font_files(entries);
            }
        }

        if !files.is_empty() {
            return Ok(Some(files));
        }
    }

    Ok(None)
}

/// List a directory in the repository. `Ok(None)` means the directory does
/// not exist (HTTP 404); other failures are errors so a rate limit or outage
/// is not misreported as "family not found".
fn list_repo_dir(client: &Client, dir: &str) -> Result<Option<Vec<RepoEntry>>> {
    let url = format!("https://api.github.com/repos/google/fonts/contents/{dir}");
    let response = client
        .get(&url)
        .send()
        .map_err(|error| StyloError::Download {
            url: url.clone(),
            message: error.to_string(),
        })?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let detail = response
            .text()
            .ok()
            .and_then(|text| {
                serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
            })
            .unwrap_or_default();
        return Err(StyloError::Download {
            url,
            message: format!("GitHub API returned HTTP {status}: {detail}"),
        });
    }

    let text = response.text().map_err(|error| StyloError::Download {
        url: url.clone(),
        message: error.to_string(),
    })?;
    let entries =
        serde_json::from_str::<Vec<RepoEntry>>(&text).map_err(|error| StyloError::Download {
            url: url.clone(),
            message: format!("unexpected GitHub API response: {error}"),
        })?;
    Ok(Some(entries))
}

fn unique_path(directory: &Path, file_name: &str) -> PathBuf {
    let candidate = directory.join(file_name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("file");
    let extension = path.extension().and_then(|extension| extension.to_str());

    for index in 1..1000 {
        let name = match extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        let candidate = directory.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }

    directory.join(format!("{stem}-{}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, download_url: Option<&str>) -> RepoEntry {
        RepoEntry {
            name: name.to_string(),
            download_url: download_url.map(str::to_string),
        }
    }

    #[test]
    fn selects_font_files_only() {
        let files = font_files(vec![
            entry("B.ttf", Some("https://example.com/b.ttf")),
            entry("OFL.txt", Some("https://example.com/OFL.txt")),
            entry("static", None),
            entry("A.otf", Some("https://example.com/a.otf")),
            entry("dir.ttf", None),
        ]);

        assert_eq!(
            files,
            vec![
                GoogleFile {
                    name: "A.otf".to_string(),
                    download_url: "https://example.com/a.otf".to_string(),
                },
                GoogleFile {
                    name: "B.ttf".to_string(),
                    download_url: "https://example.com/b.ttf".to_string(),
                },
            ]
        );
    }
}
