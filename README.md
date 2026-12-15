# 🖋️  stylo

A simple declarative font manager for Linux and macOS, written in Rust.

Declare the fonts you want in a YAML config file. Stylo downloads, extracts,
installs, updates, and removes them for you, tracking everything it installs
so cleanup is safe.

## Install

```bash
cargo install stylo-cli
```

## Usage

```bash
stylo init   # create ~/.config/stylo/config.yaml
$EDITOR ~/.config/stylo/config.yaml
stylo sync   # install fonts declared in the config
stylo list   # show configured fonts and their status
```

### Commands

| Command | Description |
|---|---|
| `stylo init [--force]` | Create an example config file |
| `stylo install [FONT...] [-i] [--force] [--dry-run]` | Install fonts from the config |
| `stylo remove [FONT...] [--all] [--dry-run]` | Remove installed fonts |
| `stylo purge [--dry-run]` | Remove every font installed by stylo |
| `stylo sync [--prune] [--force] [--dry-run]` | Install/update fonts, optionally prune removed ones |
| `stylo list` | List configured fonts and their state |
| `stylo status` | Show installed fonts from the manifest |
| `stylo clean [--dry-run]` | Remove cached downloads |
| `stylo path` | Print resolved paths |
| `stylo help [COMMAND]` | Show help |

Global options: `-v/-vv/-vvv` verbosity, `-c/--config <PATH>`, `-y/--yes`.

## Configuration

Config lives at `~/.config/stylo/config.yaml` (XDG). The XDG variables
(`XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`)
are honoured first on every platform, including macOS; when they are unset,
stylo falls back to the platform defaults (e.g.
`~/Library/Application Support/stylo/config.yaml` on macOS). Run
`stylo path` to see the resolved locations. Minimal example:

```yaml
fonts:
  - name: JetBrains Mono
    source: https://github.com/JetBrains/JetBrainsMono/releases/download/v2.304/JetBrainsMono-2.304.zip
    files:
      - "fonts/ttf/*.ttf"
```

Each entry needs `name` and `source`. Optional keys:

- `id` — stable identifier (defaults to a slug of `name`)
- `enabled` — set to `false` to skip an entry
- `files` / `exclude` — glob patterns for archive members
- `version` — change it to force a reinstall
- `sha256` — expected checksum of the downloaded file

`source` can be an http(s) URL to a font file (`.ttf`, `.otf`, `.otb`, `.ttc`,
`.otc`) or a `.zip` / `.tar.gz` archive, a `file://` URL, or a local path.

### Google Fonts shorthand

Use `google:<Family>` instead of a raw URL:

```yaml
fonts:
  - name: Bitcount
    source: google:Bitcount
```

Stylo resolves the family against the `google/fonts` repository, downloads
the font file(s), and installs them like any other source. You can also skip
the config entirely:

```bash
stylo install google:Bitcount
```

Optional `settings:` block: `font_dir` (override install directory) and
`refresh_cache` (run `fc-cache`/`atsutil` after changes, default `true`).

Stylo installs into the per-user font directory (`$XDG_DATA_HOME/fonts` on
Linux, `~/Library/Fonts` on macOS) and records installed files in a manifest
under the state directory (`$XDG_STATE_HOME/stylo/manifest.yaml`, falling
back to the platform default), which is the source of truth for removal.

## AI Disclosure

This application was entirely built using AI.
