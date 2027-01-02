# Rustudio

*[Lire cette page en français](README.md)*

A light, modular audio studio (DAW) written in Rust: audio and MIDI tracks, mixing, effects,
CLAP plugins and recording. The interface speaks English and French.

> A young project. It is developed and tried on Windows 11. Automatic tests also pass on
> Linux and macOS. On those two systems, only opening the application and a project has been
> tried.

## Features

- **Timeline**: 128 tracks, folders, colours, markers, templates, 200 steps of undo. Move, trim,
  split, repeat and crossfade clips; copy or move whole parts of a song.
- **Recording**: microphone with latency measurement and compensation, several tracks at once,
  takes kept for each pass of a loop, punch in and out.
- **Audio clips**: stretch without changing pitch, transpose without changing length, follow the
  tempo, snap hits to the grid, slice to a drum kit, play backwards.
- **Voice**: double-click an audio clip to see its sung notes, and correct their pitch.
- **MIDI**: note editor with scales, chords and step entry, arpeggiator, controllers, `.mid`
  import and export, external synthesizers and MIDI clock.
- **Sounds**: a sound creator with 197 sounds, a sampler with velocity layers, and a drum machine
  drawn as a grid or a circle.
- **Mixing**: 16 buses, noise gate, eight-band equalizer, compressor with sidechain, saturation,
  chorus, phaser, tremolo, echo and reverb on every strip; limiter, loudness in LUFS and true peak.
- **Automation**: every setting follows a curve, drawn or written from your movements.
- **Plugins**: CLAP instruments and effects, with delay compensation.
- **Export**: WAV, FLAC, MP3, AAC (M4A), Ogg Vorbis or Opus, as one file, one per track or one per
  bus.
- **Your way of working**: File, “Preferences…”: language, light or dark theme, interface size and
  every shortcut. Everything can be done with the keyboard, except drawing curves and correcting a
  voice; every button, track and clip has a name for screen readers.
- **Agents**: File, “Agents…” lets an AI assistant read the project, compose, mix, listen and
  export. Off until you turn it on; a single undo takes back its whole task.
- **Recovery**: after a crash, Rustudio offers to pick the project up within a few seconds. A plugin
  that caused it is set aside, with its settings, until you click “Try again”.
- **Previous versions**: every save keeps the one it replaces. The File menu shows what changed since,
  track by track, and goes back to it; “Undo” returns to the present.
- **Missing files**: when sounds have been moved, Rustudio looks for them. Every project since
  version 0.1 opens.

Press F1, or open the “Help” menu, for your first steps.

## Install

Download a file from the [releases page](https://github.com/GuillaumeJolyStivers/Rustudio/releases).

| System | File | Installation |
|---|---|---|
| Windows 10 and 11 | `Rustudio-…-windows-x64.exe` | Open it. No administrator rights needed |
| Ubuntu 22.04, Debian 12 and later | `rustudio_…_amd64.deb` | `sudo apt install ./rustudio_…_amd64.deb` |
| Other Linux (glibc 2.35) | `rustudio-…-linux-x86_64.tar.gz` | `tar -xzf rustudio-….tar.gz -C ~/.local` |
| macOS 11 and later | `Rustudio-…-macos.dmg` | Drag Rustudio into Applications |

These files are not signed by a recognised publisher. Windows may show “Windows protected your
PC”: choose “More info”, then “Run anyway”. macOS blocks the first opening: allow it in System
Settings, “Privacy & Security”.

When a new version exists, a button says so in the menu bar; one click installs it. Rustudio looks
for it at most once a day, on GitHub, and sends nothing else. This can be turned off in “Help”,
“About Rustudio…”.

## Control Rustudio with an agent

In File, “Agents…”, tick “Let an agent control Rustudio”, choose what it can do, then “Copy the
command”. It is the command of an MCP server, to add to your agent:

| System | Command |
|---|---|
| Windows | `"…\Rustudio\rustudio-agent.exe" mcp` |
| Linux | `rustudio agent mcp` |
| macOS | `/Applications/Rustudio.app/Contents/MacOS/rustudio agent mcp` |

Rustudio must stay open. The same commands work in a terminal and in scripts; on Windows, replace
`rustudio agent` with `rustudio-agent`:

```sh
rustudio agent tools
rustudio agent call get_project
rustudio agent call set_project '{"tempo": 92}'
```

- **Rights**: read and listen, edit the project, or also save and export.
- **Your agreement** is asked before saving, replacing a file, or leaving the project folder. No
  answer means no. An agent cannot open the microphone.
- **Undo**: everything it does for one request counts as one step.
- **Access**: this computer only, with a key. An online agent passes what it reads of the project
  on to its own service.

## Build

You need [Rust](https://rustup.rs) 1.95 or later and a linker. On Linux, the ALSA development
headers are needed too (`libasound2-dev` on Debian and Ubuntu).

```sh
cargo run --release
cargo test --workspace
```

The [README in French](README.md) gives every detail, and the
[roadmap](docs/FEUILLE_DE_ROUTE.md), in French, holds the design rules.

## Licence

Copyright (C) 2026 GuillaumeJolyStivers

Rustudio is free software, under the GNU General Public License, version 3 or, at your option, any
later version. It comes without any warranty. The full text is in [LICENSE](LICENSE). Third-party
licences are gathered in [LICENCES-TIERCES.txt](packaging/LICENCES-TIERCES.txt).
