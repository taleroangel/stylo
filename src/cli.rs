use std::{
    io::{IsTerminal, stdout},
    path::PathBuf,
};

use anyhow::{Result, bail};
use clap::{Args, CommandFactory, Parser, Subcommand};
use clap_help::Printer;
use termimad::MadSkin;

const USAGE_TEMPLATE: &str = "
**Usage: ** `${name} [options] [command]`
";

const COMMANDS_TEMPLATE: &str = "
**Commands:**
${command-lines
* `${command}` — ${about}
}
";

const INTRO: &str = "
# Stylo

Declarative font manager for **Linux** and **macOS**.

Declare fonts in `~/.config/stylo/config.yaml`, then let stylo install,
update, and remove them:

```bash
stylo init
$EDITOR ~/.config/stylo/config.yaml
stylo sync
```

Fonts can come from a direct `.ttf`, `.otf`, `.otb`, `.ttc`, or `.otc` URL,
from `.zip` / `.tar.gz` archives, from `file://` URLs, or from local paths.
";

/// Application launch arguments.
#[derive(Debug, Parser)]
#[command(
    name = "stylo",
    version,
    about = "Declarative font manager for Linux and macOS",
    disable_help_flag = true,
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    /// Print help
    #[arg(short, long)]
    pub help: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Options accepted by every subcommand.
#[derive(Debug, Clone, Args)]
pub struct GlobalArgs {
    /// Increase verbosity (-v info, -vv debug, -vvv trace)
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Path to the configuration file [default: XDG config directory]
    #[arg(short, long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Assume "yes" for confirmation prompts
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create a config file with an example
    Init(InitArgs),
    /// Install fonts declared in the config
    Install(InstallArgs),
    /// Remove installed fonts
    Remove(RemoveArgs),
    /// Remove every font installed by stylo
    Purge(PurgeArgs),
    /// Reconcile installed fonts with the config
    Sync(SyncArgs),
    /// List configured fonts and their state
    List,
    /// Show the installed manifest
    Status,
    /// Remove cached downloads
    Clean(CleanArgs),
    /// Print resolved paths
    Path,
    /// Print help for a command
    Help(HelpArgs),
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Overwrite an existing config file
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    /// Font names or ids to install (default: all enabled entries)
    #[arg(value_name = "FONT")]
    pub fonts: Vec<String>,

    /// Choose fonts interactively
    #[arg(short, long)]
    pub interactive: bool,

    /// Reinstall even when the entry is already up to date
    #[arg(long)]
    pub force: bool,

    /// Show what would happen without changing anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    /// Font names or ids to remove
    #[arg(value_name = "FONT")]
    pub fonts: Vec<String>,

    /// Remove every font recorded in the manifest
    #[arg(long)]
    pub all: bool,

    /// Show what would happen without changing anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct PurgeArgs {
    /// Show what would happen without changing anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Remove fonts that are no longer present (or enabled) in the config
    #[arg(long)]
    pub prune: bool,

    /// Reinstall every entry
    #[arg(long)]
    pub force: bool,

    /// Show what would happen without changing anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Show what would be removed without deleting anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct HelpArgs {
    /// Command to show help for
    #[arg(value_name = "COMMAND")]
    pub command: Option<String>,
}

/// Print help with clap-help (a termimad-rendered clap help).
pub fn print_help(command: Option<&str>) -> Result<()> {
    let root = Cli::command();

    if let Some(name) = command {
        if let Some(subcommand) = root.find_subcommand(name) {
            let mut printer = Printer::new(subcommand.clone()).without("author");
            if !stdout().is_terminal() {
                printer = printer.with_skin(MadSkin::no_style());
            }
            printer.print_help();
            return Ok(());
        }
        bail!("unknown command `{name}`; run `stylo --help` for the command list");
    }

    let commands: Vec<(String, String)> = root
        .get_subcommands()
        .filter(|subcommand| !subcommand.is_hide_set())
        .map(|subcommand| {
            (
                subcommand.get_name().to_string(),
                subcommand
                    .get_about()
                    .map(|about| about.to_string())
                    .unwrap_or_default(),
            )
        })
        .collect();

    let mut printer = Printer::new(root)
        .with("introduction", INTRO)
        .with("usage", USAGE_TEMPLATE)
        .with("commands", COMMANDS_TEMPLATE)
        .without("author");

    if !stdout().is_terminal() {
        printer = printer.with_skin(MadSkin::no_style());
    }

    let position = printer
        .template_keys_mut()
        .iter()
        .position(|key| *key == "usage")
        .unwrap_or(3)
        + 1;
    printer.template_keys_mut().insert(position, "commands");

    for (name, about) in commands {
        printer
            .expander_mut()
            .sub("command-lines")
            .set("command", name)
            .set_md("about", about);
    }

    printer.print_help();
    Ok(())
}
