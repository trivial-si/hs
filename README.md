![hs by trivial.si. Local time tracking, inspired by Project Hamster](assets/social-preview.png#gh-light-mode-only)
![hs by trivial.si. Local time tracking, inspired by Project Hamster](assets/social-preview-dark.png#gh-dark-mode-only)

# hs: your time, on your terms

Local time tracking, tasks, and focus sessions for your terminal. Written in Rust. Inspired by [Project Hamster](https://github.com/projecthamster/hamster).

[![Rust checks](https://github.com/trivial-si/hs/actions/workflows/ci.yml/badge.svg)](https://github.com/trivial-si/hs/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

**hs by [trivial.si](https://trivial.si)** stores your tasks and time in a local SQLite database. Start from the command line or use the keyboard-driven terminal interface. Timers survive closing the terminal and restarting the computer.

- Track activities with categories and tags; filter, report (including weekly timesheets), and export to TSV, CSV, or JSON.
- Organize tasks in an Eisenhower matrix, edit metadata or start ad-hoc timers in the TUI, and review Today/Weekly reports inline.
- Run Pomodoro focus sessions with configurable defaults, optional sounds, and optional desktop notifications.
- Import history from Project Hamster (schema v9), Watson, or Timewarrior, and sync across machines with deterministic JSONL files.
- Display active timers in Waybar, tmux, or SketchyBar via `hs status --short`.
- Use the JSON API or local MCP server for task classification and weekly reviews.

**Status:** early development, with Linux as the primary supported platform (macOS builds and core tests run in CI; manual testing feedback is welcome). Interfaces may evolve before 1.0; database and behavior changes are documented in the [changelog](CHANGELOG.md). Keep backups of important history.

## Get started

**Homebrew (macOS and Linux):**

```sh
brew install trivial-si/tap/hs
```

**Cargo (crates.io, installs the `hs` binary):**

```sh
cargo install hs-time --locked
# Or install a prebuilt release binary with cargo-binstall:
cargo binstall hs-time
```

**Prebuilt binaries (Linux x86-64/ARM64 and macOS Apple Silicon/Intel):** download the archive for your platform and `SHA256SUMS` from [GitHub Releases](https://github.com/trivial-si/hs/releases), verify the checksum, and install `hs`:

```sh
# Linux x86-64 example (on macOS use `shasum -a 256 -c SHA256SUMS` and the macos archive):
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf hs-v0.2.0-linux-x86_64.tar.gz
install -Dm755 hs-v0.2.0-linux-x86_64/hs "$HOME/.local/bin/hs"
```

**Build from source** with Rust 1.88 or newer and a C compiler for the bundled SQLite library:

```sh
git clone https://github.com/trivial-si/hs.git
cd hs
cargo build --release --locked
install -Dm755 target/release/hs "$HOME/.local/bin/hs"
```

Packaging files for [Homebrew](packaging/homebrew/README.md) and [Arch Linux AUR](packaging/aur/README.md) are in `packaging/`. See the [user guide](docs/guide.md#backups-and-shell-completion) for shell completion setup.

Ensure `~/.local/bin` is on your `PATH`. Then try:

```sh
hs start 'Writing@Work, #project'
hs stop
hs list --today
```

Or plan a task and open the terminal interface:

```sh
hs task add 'Finish the proposal' --quadrant plan
hs tui
```

Press `?` for keyboard help. Select a task and press `s` to track it or Space to start a focus session. Quitting leaves the timer saved.

[![Animated demo of hs: adding a task, viewing the Eisenhower matrix, running a Pomodoro focus session in hs tui, and checking that the timer persists after quitting](assets/demo-tui.gif)](docs/demo.md)

To try this with fictional tasks and a throwaway database, run the [terminal demo](docs/demo.md).

The default database is `~/.local/share/hs/hs.db` (or under an absolute `XDG_DATA_HOME`). Use `hs --db ./trial.db …` to experiment with a separate database. Use `hs backup ./hs-backup.db` to create a consistent backup at a new path.

## Coming from Hamster?

I built hs because I loved Project Hamster's simple approach to tracking time. This independent Rust implementation carries that inspiration into the terminal, with task planning, focus sessions, and an importer for existing history.

hs is developed independently of Project Hamster. Thank you to the Hamster developers and contributors who made the original possible.

Read the [migration guide](docs/hamster.md) for supported schemas, a trial import, and behavior differences. See [upstream credits](NOTICE).

## Documentation

- [User guide](docs/guide.md): tracking, tasks, TUI, Pomodoro, reports, backup, and completion.
- [Terminal demo](docs/demo.md): a scripted tour with fictional tasks and a temporary database.
- [Hamster migration](docs/hamster.md): importing existing history.
- [Time-tracking and task-manager alternatives](docs/alternatives.md): compare workflows and migration options.
- [JSON API and MCP](docs/agents.md): local agent integration and write safeguards.
- [Architecture](docs/architecture.md): where the code lives and how it fits together.
- [Roadmap](ROADMAP.md) and [release history](CHANGELOG.md).

## Contribute

Bug reports, documentation, testing, design, and code are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md) or the [good first issues](https://github.com/trivial-si/hs/labels/good%20first%20issue). You do not need to be a Rust expert to help.

Use [issues](https://github.com/trivial-si/hs/issues) for reproducible bugs and scoped proposals, and [discussions](https://github.com/trivial-si/hs/discussions) for questions and ideas. Please follow the [code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities through the [security policy](SECURITY.md).

## License

[GPL-3.0-or-later](LICENSE). See [NOTICE](NOTICE) for Project Hamster attribution and asset provenance.
