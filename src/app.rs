use std::{
    collections::{HashMap, HashSet},
    fs,
};

use anyhow::{Context, Result, bail};
use log::warn;

use crate::{
    cache,
    cli::{
        CleanArgs, Cli, Command, GlobalArgs, InitArgs, InstallArgs, PurgeArgs, RemoveArgs, SyncArgs,
    },
    config::Config,
    error::StyloError,
    installer::{Installer, Options, Summary},
    manifest::Manifest,
    paths::Paths,
    ui,
    util::{display_path, human_size},
};

pub fn run(cli: Cli) -> Result<()> {
    let paths = Paths::discover(cli.global.config.as_deref())
        .context("failed to resolve the user's directories")?;

    match cli.command {
        None => {
            crate::cli::print_help(None)?;
            Ok(())
        }
        Some(Command::Help(args)) => {
            crate::cli::print_help(args.command.as_deref())?;
            Ok(())
        }
        Some(Command::Init(args)) => cmd_init(&paths, &args),
        Some(Command::Install(args)) => cmd_install(&paths, args),
        Some(Command::Remove(args)) => cmd_remove(&paths, &cli.global, args),
        Some(Command::Purge(args)) => cmd_purge(&paths, &cli.global, args),
        Some(Command::Sync(args)) => cmd_sync(&paths, &cli.global, args),
        Some(Command::List) => cmd_list(&paths),
        Some(Command::Status) => cmd_status(&paths),
        Some(Command::Clean(args)) => cmd_clean(&paths, &args),
        Some(Command::Path) => cmd_path(&paths),
    }
}

fn cmd_init(paths: &Paths, args: &InitArgs) -> Result<()> {
    if paths.config_file.exists() && !args.force {
        bail!(
            "config already exists at {} (use --force to overwrite)",
            paths.config_file.display()
        );
    }

    paths.ensure_config_parent()?;
    fs::write(&paths.config_file, Config::example())
        .with_context(|| format!("failed to write {}", paths.config_file.display()))?;

    ui::print_markdown(&format!(
        "**Created** `{}`.\n\nEdit it, then run `stylo sync`.\n",
        display_path(&paths.config_file, &paths.home_dir)
    ));
    Ok(())
}

/// Family name of a `google:<Family>` selector, matched case-insensitively
/// like [`crate::source::Source::parse`].
fn google_family(selector: &str) -> Option<String> {
    let selector = selector.trim();
    if selector
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("google:"))
    {
        let family = selector[7..].trim();
        (!family.is_empty()).then(|| family.to_string())
    } else {
        None
    }
}

fn cmd_install(paths: &Paths, args: InstallArgs) -> Result<()> {
    // A purely ad-hoc Google Fonts install must also work without a config
    // file; fall back to defaults (with a warning) instead of failing.
    let all_google = !args.fonts.is_empty()
        && args
            .fonts
            .iter()
            .all(|selector| google_family(selector).is_some());
    let config = if all_google {
        match Config::load_optional(&paths.config_file) {
            Ok(config) => config.unwrap_or_default(),
            Err(error) => {
                warn!(
                    "ignoring {} for ad-hoc install: {error}",
                    paths.config_file.display()
                );
                Config::default()
            }
        }
    } else {
        load_config(paths)?
    };

    let mut entries = if args.fonts.is_empty() {
        config.enabled_entries()
    } else {
        // Resolve each selector separately so configured fonts and ad-hoc
        // `google:<Family>` shorthands can be mixed in one command.
        let mut resolved = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for selector in &args.fonts {
            match config.find_entries(std::slice::from_ref(selector)) {
                Ok(found) => {
                    for entry in found {
                        if seen.insert(entry.id().unwrap_or_else(|_| entry.name.clone())) {
                            resolved.push(entry);
                        }
                    }
                }
                Err(error) => match google_family(selector) {
                    Some(family) => {
                        let entry = crate::config::FontEntry::google(&family);
                        if seen.insert(entry.id().unwrap_or_else(|_| entry.name.clone())) {
                            resolved.push(entry);
                        }
                    }
                    None => return Err(error.into()),
                },
            }
        }
        resolved
    };

    if entries.is_empty() {
        ui::print_markdown("No enabled fonts in the config.\n");
        return Ok(());
    }

    if args.interactive {
        if !ui::is_interactive() {
            bail!("--interactive requires a terminal");
        }

        let mut labels = HashMap::new();
        let mut choices = Vec::new();
        for entry in &entries {
            let id = entry.id()?;
            let label = format!("{} [{}]", entry.name, id);
            labels.insert(label.clone(), id);
            choices.push(label);
        }
        let selected = ui::multi_select("Select fonts to install", choices)?;
        if selected.is_empty() {
            ui::print_markdown("No fonts selected.\n");
            return Ok(());
        }

        let ids: HashSet<String> = selected
            .iter()
            .filter_map(|label| labels.get(label).cloned())
            .collect();
        entries.retain(|entry| entry.id().map(|id| ids.contains(&id)).unwrap_or(false));
    }

    if entries.is_empty() {
        bail!("no fonts selected");
    }

    ui::print_markdown(&format!("### Installing {} font set(s)\n", entries.len()));

    let mut installer = Installer::new(
        paths,
        &config,
        Options {
            dry_run: args.dry_run,
            force: args.force,
        },
    )?;
    let summary = installer.install(&entries)?;

    print_summary(&summary);
    if summary.failed > 0 {
        bail!("{} font set(s) failed to install", summary.failed);
    }
    Ok(())
}

fn cmd_remove(paths: &Paths, global: &GlobalArgs, args: RemoveArgs) -> Result<()> {
    // The manifest is the source of truth for removal, so a broken config must
    // not prevent cleanup.
    let config = match Config::load_optional(&paths.config_file) {
        Ok(config) => config,
        Err(error) => {
            warn!(
                "ignoring {} for removal: {error}",
                paths.config_file.display()
            );
            None
        }
    };
    let manifest = Manifest::load(&paths.manifest_file)?;

    let mut ids = Vec::new();

    if args.all {
        ids.extend(manifest.entries.keys().cloned());
    } else if !args.fonts.is_empty() {
        for selector in &args.fonts {
            let mut matched = false;

            if let Some(config) = &config
                && let Ok(entries) = config.find_entries(std::slice::from_ref(selector))
            {
                for entry in entries {
                    ids.push(entry.id()?);
                }
                matched = true;
            }

            if !matched && manifest.entries.contains_key(selector) {
                ids.push(selector.clone());
                matched = true;
            }

            if !matched
                && let Some((id, _)) = manifest
                    .entries
                    .iter()
                    .find(|(_, entry)| entry.name.eq_ignore_ascii_case(selector))
            {
                ids.push(id.clone());
                matched = true;
            }

            if !matched {
                bail!("unknown font `{selector}` (not in the config or the manifest)");
            }
        }
    } else {
        if !ui::is_interactive() {
            bail!("specify font names, or use --all");
        }
        if manifest.entries.is_empty() {
            ui::print_markdown("No fonts are installed.\n");
            return Ok(());
        }

        let mut labels = HashMap::new();
        let mut choices = Vec::new();
        for (id, entry) in &manifest.entries {
            let label = format!("{} [{}]", entry.name, id);
            labels.insert(label.clone(), id.clone());
            choices.push(label);
        }
        let selected = ui::multi_select("Select fonts to remove", choices)?;
        for label in selected {
            if let Some(id) = labels.get(&label) {
                ids.push(id.clone());
            }
        }
    }

    ids.sort();
    ids.dedup();

    if ids.is_empty() {
        ui::print_markdown("Nothing to remove.\n");
        return Ok(());
    }

    if !global.yes && !args.dry_run {
        if !ui::is_interactive() {
            return Err(StyloError::ConfirmationRequired.into());
        }
        if !ui::confirm(&format!("Remove {} font set(s)?", ids.len()), false)? {
            ui::print_markdown("Cancelled.\n");
            return Ok(());
        }
    }

    let fallback = Config::default();
    let config = config.as_ref().unwrap_or(&fallback);
    let mut installer = Installer::new(
        paths,
        config,
        Options {
            dry_run: args.dry_run,
            force: false,
        },
    )?;
    let summary = installer.remove(&ids)?;

    print_summary(&summary);
    if summary.failed > 0 {
        bail!("{} font set(s) failed to remove", summary.failed);
    }
    Ok(())
}

fn cmd_purge(paths: &Paths, global: &GlobalArgs, args: PurgeArgs) -> Result<()> {
    let manifest = Manifest::load(&paths.manifest_file)?;

    if manifest.entries.is_empty() {
        ui::print_markdown("No fonts are installed.\n");
        return Ok(());
    }

    let ids: Vec<String> = manifest.entries.keys().cloned().collect();

    if !global.yes && !args.dry_run {
        if !ui::is_interactive() {
            return Err(StyloError::ConfirmationRequired.into());
        }
        if !ui::confirm(
            &format!("Remove all {} installed font set(s)?", ids.len()),
            false,
        )? {
            ui::print_markdown("Cancelled.\n");
            return Ok(());
        }
    }

    // A broken config must not prevent cleanup; fall back to defaults.
    let config = match Config::load_optional(&paths.config_file) {
        Ok(config) => config.unwrap_or_default(),
        Err(error) => {
            warn!(
                "ignoring {} for purge: {error}",
                paths.config_file.display()
            );
            Config::default()
        }
    };

    let mut installer = Installer::new(
        paths,
        &config,
        Options {
            dry_run: args.dry_run,
            force: false,
        },
    )?;
    let summary = installer.remove(&ids)?;

    print_summary(&summary);
    if summary.failed > 0 {
        bail!("{} font set(s) failed to remove", summary.failed);
    }
    Ok(())
}

fn cmd_sync(paths: &Paths, global: &GlobalArgs, args: SyncArgs) -> Result<()> {
    let config = load_config(paths)?;
    let entries = config.enabled_entries();

    let mut installer = Installer::new(
        paths,
        &config,
        Options {
            dry_run: args.dry_run,
            force: args.force,
        },
    )?;

    let orphans = installer.orphans(&entries);
    let mut prune = args.prune;

    if prune && !orphans.is_empty() && !args.dry_run && !global.yes {
        if !ui::is_interactive() {
            return Err(StyloError::ConfirmationRequired.into());
        }

        let names = orphans
            .iter()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let question = format!(
            "Remove {} font set(s) no longer in the config ({names})?",
            orphans.len()
        );
        if !ui::confirm(&question, false)? {
            prune = false;
            ui::print_markdown(
                "Keeping orphaned fonts. Run `stylo sync --prune --yes` to remove them later.\n",
            );
        }
    }

    let summary = installer.sync(&entries, prune)?;

    print_summary(&summary);
    if summary.failed > 0 {
        bail!("{} font set(s) failed", summary.failed);
    }
    Ok(())
}

fn cmd_list(paths: &Paths) -> Result<()> {
    let config = load_config(paths)?;
    let manifest = Manifest::load(&paths.manifest_file)?;
    let font_dir = config.effective_font_dir(paths)?;

    if config.fonts.is_empty() {
        ui::print_markdown(&format!(
            "No fonts configured in `{}`.\n",
            display_path(&paths.config_file, &paths.home_dir)
        ));
        return Ok(());
    }

    let mut rows = Vec::new();
    for entry in &config.fonts {
        let id = entry.id()?;
        let installed = manifest.entries.get(&id);

        let status = if !entry.enabled {
            "disabled"
        } else if let Some(installed) = installed {
            if installed.source != entry.source.trim()
                || installed.version != entry.version
                || installed.checksum != entry.normalized_sha256()
                || installed.font_dir != font_dir
            {
                "update"
            } else if installed.files.is_empty()
                || installed.files.iter().any(|file| !file.path.is_file())
            {
                "incomplete"
            } else {
                "installed"
            }
        } else {
            "not installed"
        };

        let files = installed
            .map(|installed| installed.files.len().to_string())
            .unwrap_or_else(|| "-".to_string());

        rows.push(vec![
            entry.name.clone(),
            id,
            status.to_string(),
            entry.source.clone(),
            files,
        ]);
    }

    ui::print_table(&["Name", "ID", "Status", "Source", "Files"], &rows);
    ui::print_markdown(&format!(
        "\nConfig: `{}`\nFonts:  `{}`\n",
        display_path(&paths.config_file, &paths.home_dir),
        display_path(&font_dir, &paths.home_dir)
    ));
    Ok(())
}

fn cmd_status(paths: &Paths) -> Result<()> {
    let manifest = Manifest::load(&paths.manifest_file)?;

    if manifest.entries.is_empty() {
        ui::print_markdown(&format!(
            "No fonts are installed.\n\nManifest: `{}`\n",
            display_path(&paths.manifest_file, &paths.home_dir)
        ));
        return Ok(());
    }

    let mut rows = Vec::new();
    for (id, entry) in &manifest.entries {
        let size = entry.files.iter().map(|file| file.size).sum::<u64>();
        rows.push(vec![
            entry.name.clone(),
            id.clone(),
            entry.installed_at.clone(),
            entry.files.len().to_string(),
            human_size(size),
        ]);
    }

    ui::print_table(&["Name", "ID", "Installed", "Files", "Size"], &rows);
    ui::print_markdown(&format!(
        "\n{}\nManifest: `{}`\n",
        manifest.summary(),
        display_path(&paths.manifest_file, &paths.home_dir)
    ));
    Ok(())
}

fn cmd_clean(paths: &Paths, args: &CleanArgs) -> Result<()> {
    let bytes = cache::clean(paths, args.dry_run)?;

    let font_dir = font_dir_or_default(paths);
    let staging = cache::clean_staging(&font_dir, args.dry_run)?;

    let action = if args.dry_run {
        "Would remove"
    } else {
        "Removed"
    };
    let staging_note = if staging == 0 {
        String::new()
    } else {
        format!(" and {staging} stale staging director(ies)")
    };

    ui::print_markdown(&format!(
        "**{action}** {} from the cache{staging_note}.\n",
        human_size(bytes)
    ));
    Ok(())
}

fn cmd_path(paths: &Paths) -> Result<()> {
    let font_dir = font_dir_or_default(paths);

    let rows = vec![
        vec![
            "Config".to_string(),
            display_path(&paths.config_file, &paths.home_dir),
        ],
        vec![
            "Manifest".to_string(),
            display_path(&paths.manifest_file, &paths.home_dir),
        ],
        vec![
            "Cache".to_string(),
            display_path(&paths.cache_dir, &paths.home_dir),
        ],
        vec![
            "Data".to_string(),
            display_path(&paths.data_dir, &paths.home_dir),
        ],
        vec![
            "State".to_string(),
            display_path(&paths.state_dir, &paths.home_dir),
        ],
        vec![
            "Fonts".to_string(),
            display_path(&font_dir, &paths.home_dir),
        ],
    ];

    ui::print_table(&["Path", "Location"], &rows);
    Ok(())
}

fn load_config(paths: &Paths) -> Result<Config> {
    Config::load(&paths.config_file).with_context(|| {
        format!(
            "could not load the config at {}",
            paths.config_file.display()
        )
    })
}

/// Resolve the font directory without making diagnostics fail on a broken
/// config: `path` and `clean` should still work when the config needs fixing.
fn font_dir_or_default(paths: &Paths) -> std::path::PathBuf {
    match Config::load_optional(&paths.config_file) {
        Ok(Some(config)) => config.effective_font_dir(paths).unwrap_or_else(|error| {
            warn!("could not resolve `settings.font_dir`: {error}; using the default");
            paths.font_dir.clone()
        }),
        Ok(None) => paths.font_dir.clone(),
        Err(error) => {
            warn!(
                "could not load {}: {error}; using the default font directory",
                paths.config_file.display()
            );
            paths.font_dir.clone()
        }
    }
}

fn print_summary(summary: &Summary) {
    let mut parts = Vec::new();

    if summary.installed > 0 {
        parts.push(format!("**{}** installed", summary.installed));
    }
    if summary.updated > 0 {
        parts.push(format!("**{}** updated", summary.updated));
    }
    if summary.removed > 0 {
        parts.push(format!("**{}** removed", summary.removed));
    }
    if summary.planned > 0 {
        parts.push(format!("**{}** planned", summary.planned));
    }
    if summary.skipped > 0 {
        parts.push(format!("{} skipped", summary.skipped));
    }
    if summary.failed > 0 {
        parts.push(format!("**{}** failed", summary.failed));
    }
    if parts.is_empty() {
        parts.push("nothing to do".to_string());
    }

    ui::print_markdown(&format!("\n**Summary:** {}\n", parts.join(" · ")));
}
