use std::{fs, path::Path};

use log::{debug, info};

use crate::{
    error::{Result, StyloError},
    paths::Paths,
    util::human_size,
};

/// Remove everything under the stylo cache directory.
///
/// Downloads are normally deleted as soon as an installation finishes; this
/// command is a safety valve for interrupted runs.
pub fn clean(paths: &Paths, dry_run: bool) -> Result<u64> {
    if !paths.cache_dir.exists() {
        debug!(
            "cache directory does not exist: {}",
            paths.cache_dir.display()
        );
        return Ok(0);
    }

    let mut bytes = 0_u64;
    let entries = fs::read_dir(&paths.cache_dir)
        .map_err(|error| StyloError::read(&paths.cache_dir, error))?;

    for entry in entries {
        let entry = entry.map_err(|error| StyloError::read(&paths.cache_dir, error))?;
        let path = entry.path();
        let metadata = entry
            .metadata()
            .map_err(|error| StyloError::read(&path, error))?;

        if metadata.is_dir() {
            bytes += directory_size(&path)?;
            if !dry_run {
                fs::remove_dir_all(&path).map_err(|error| StyloError::write(&path, error))?;
            }
        } else {
            bytes += metadata.len();
            if !dry_run {
                fs::remove_file(&path).map_err(|error| StyloError::write(&path, error))?;
            }
        }
    }

    if !dry_run {
        fs::create_dir_all(&paths.cache_dir)
            .map_err(|error| StyloError::write(&paths.cache_dir, error))?;
        info!("cleaned {} from the cache", human_size(bytes));
    }

    Ok(bytes)
}

fn directory_size(path: &Path) -> Result<u64> {
    let mut total = 0_u64;
    let entries = fs::read_dir(path).map_err(|error| StyloError::read(path, error))?;

    for entry in entries {
        let entry = entry.map_err(|error| StyloError::read(path, error))?;
        let child = entry.path();
        let metadata = entry
            .metadata()
            .map_err(|error| StyloError::read(&child, error))?;
        if metadata.is_dir() {
            total += directory_size(&child)?;
        } else {
            total += metadata.len();
        }
    }

    Ok(total)
}

/// Remove stylo staging directories left inside the font directory by an
/// interrupted run. Only names created by stylo are touched.
pub fn clean_staging(font_dir: &Path, dry_run: bool) -> Result<usize> {
    if !font_dir.exists() {
        return Ok(0);
    }

    let mut removed = 0;
    let entries = fs::read_dir(font_dir).map_err(|error| StyloError::read(font_dir, error))?;

    for entry in entries {
        let entry = entry.map_err(|error| StyloError::read(font_dir, error))?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(".stylo-stage-") {
            continue;
        }

        removed += 1;
        if !dry_run {
            fs::remove_dir_all(&path).map_err(|error| StyloError::write(&path, error))?;
        }
    }

    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_directory() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache");
        fs::create_dir_all(cache.join("nested")).unwrap();
        fs::write(cache.join("nested/file"), b"data").unwrap();

        let paths = Paths::custom(
            directory.path().to_path_buf(),
            directory.path().join("config.yaml"),
            directory.path().join("config"),
            cache.clone(),
            directory.path().join("data"),
            directory.path().join("state"),
            directory.path().join("fonts"),
        );

        let bytes = clean(&paths, false).unwrap();
        assert_eq!(bytes, 4);
        assert!(cache.exists());
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
    }

    #[test]
    fn dry_run_keeps_files() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("file"), b"data").unwrap();

        let paths = Paths::custom(
            directory.path().to_path_buf(),
            directory.path().join("config.yaml"),
            directory.path().join("config"),
            cache.clone(),
            directory.path().join("data"),
            directory.path().join("state"),
            directory.path().join("fonts"),
        );

        let bytes = clean(&paths, true).unwrap();
        assert_eq!(bytes, 4);
        assert!(cache.join("file").exists());
    }
}
