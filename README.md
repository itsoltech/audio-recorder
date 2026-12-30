# Audio Recorder

A desktop app that captures audio from single applications, from
everything the system plays and from input devices, sends it through a
graph of processing modules and records it to files. It is written in
Rust with [GPUI](https://www.gpui.rs) and [gpui-kit](https://crates.io/crates/gpui-kit).

[Download Audio Recorder](https://github.com/itsoltech/audio-recorder/releases/latest)
for macOS 15 or later on Apple silicon or [Windows 11 x64](#windows-11-x64).
See the [illustrated guide](docs/guide.md) for your first recording, editing and updates.
Linux application and system capture are planned.

![Audio Recorder session with separate microphone and FaceTime tracks and a shared mix](docs/assets/studio-interview.png)

## What it does

A session is a graph of modules wired from sources to outputs. Each
running session has its own real-time engine, and several sessions can
run at once.

- Sources: App Source (one application), System Mix (everything the
  system plays) and Input (a microphone or another input device, with
  channel selection). An App Source waits for an application that is not
  running and resumes when it starts again.
- Processing: Gain, Level Meter, Limiter, Compressor, 5-Band EQ and
  Speech Denoise (RNNoise). Each of them can be bypassed without clicks.
- Outputs: Monitor (an output device) and File Recorder, writing WAV or
  FLAC at 16 or 24 bits, or Ogg Opus at 16 to 256 kbps, in stereo or
  mono.

Recordings stay playable while they are written, and recordings cut short
by a crash are repaired at the next start. Each session window lists its
takes with a waveform and playback. When an application in a session
starts using the microphone, for example for a call, the app suggests
starting the recording, and stopping it when the call ends.

## Startup and background

Open **Sessions → Settings → Startup and background**. Both switches are
off by default. Turn on the first to start Audio Recorder when you sign in.
Turn on both to start with just the menu bar or system tray icon. Signing
in never starts a recording.

- **macOS** — Enable **Hide from the Dock when the last window closes**.
  Active sessions continue. Choose **Open Audio Recorder** from the waveform
  menu to bring back Sessions and the Dock icon. Open at login requires the
  signed app bundle. macOS may ask you to approve it in System Settings.
- **Windows** — Enable **Keep running in the system tray when Sessions closes**.
  Click the tray icon to reopen Sessions or right-click for Recordings and
  Quit. If you move the portable EXE, enable **Open at sign-in** again from
  its new location.

Use **Quit** in the menu to exit completely. Audio Recorder asks before
stopping running sessions or closing recording editors.

## Quick Record on macOS

Click the waveform in the menu bar or choose **Audio Recorder → Quick Record…**.
Choose **Microphone** for the first channel of the default input, **System Audio**
for stereo playback, **Microphone + System Audio** for a limited stereo mix,
or **Application** for one running app. Recording starts immediately using
the default format and takes folder in Settings.

Quick Record creates a regular session. Selecting the same source again
opens its editor if active or starts a new take if stopped. Changing the
signal path or default format creates a separate session on the next use,
preserving your edits. For custom setups, choose **… → Add to Favorites**
on a session card (or press **F** in that menu) to start it from the menu bar.

The menu bar shows elapsed time for one active session or a count for
several. Choose **Pause** to suspend writing to all files in a session.
Input capture, meters and monitoring continue. **Resume** continues the
same take without adding silence. **Stop** saves it, even while paused.
Closing the windows leaves sessions running.

Enable **Open Menu with ⌃⌥⌘R** to open the menu from another app with
Control–Option–Command–R. The shortcut is off by default.

## Recordings library

Press **⌘L** on macOS, click **Library** in Sessions or choose **Recordings
Library** from the menu bar. Right-click a take in a session and choose
**Open in Library** to jump to it.

Search across titles, sessions, tags, marker notes and recorded application
names. Use the star to save a favorite. The **…** menu lets you rename the
file, edit comma-separated tags, open its session or reveal it in Finder.
Group by date, session or application and sort by time, title, length or size.
Application names are captured for each recorder from version 0.3.0 onward.
Older takes without this information appear under **Other sources**.

- Select a take with a click or the arrow keys. Double-click or press Space
  in the list to play or pause. Click the waveform to seek or jump by 5 seconds.
- Adjust speed from 0.5× to 2× in 0.25× steps. Speed also changes pitch.
  Click the speed value to reset it.
- Set **A** at the start of a passage and **B** at the end. Use **×** to
  clear the loop. Zoom up to 64× and scroll across the waveform to pan.
- Click **+ Marker** to mark the current position. Use the pencil to add a
  note and click a numbered flag to jump back to it.

Deleting a session keeps its takes in the library. Tags, markers and favorites
are stored locally in the recordings index. Reconnect external drives and
return to the library to refresh missing files.

## Editing a recording

Select a recording in **Library** and press **E** or click **Edit**. You can
also right-click a take in a session and choose **Edit recording…**.
The editor reads the source to build a waveform. It saves the current edit
in the local library index after each change. Playing a take in the library
or session still plays the original, with its original markers.

1. Drag across the waveform to select a passage. Drag either end to adjust
   it. Click to move the playhead, or press **Esc** to clear the selection.
   Zoom with the magnifiers or pinch, then scroll to pan.
2. Press **Space** to play or pause at normal speed. **Loop** (**L**)
   repeats the selection, or the full edit if nothing is selected. With
   Loop off, playback stops at the end of the selection or edit. Use the
   arrow keys to move by one second or hold **Shift** to move by 10 ms.
3. **Trim** keeps the selection. **Cut** removes it. **Mute** keeps its
   duration. **Fade in** and **Fade out** span the selected passage.
   **Normalize** sets the sample peak to −1 dBFS across both channels,
   using the selection or the whole edit when nothing is selected.
4. Choose **Full edit** or **Selection**, choose a format and click the
   export button (**⌘E**). Pick a new filename. Export preserves the channel
   count at 48 kHz and supports WAV and FLAC at 16 or 24 bits, plus Ogg Opus
   at 128 kbps. Existing files are never replaced.

Use **⌘Z** and **⇧⌘Z** to undo and redo up to 64 changes while the editor
is open. **Restore original** clears the edit, even after reopening the
window. Keep the source file available until you have exported your copy.
Older versions do not preserve saved edits when rewriting the library.

### Effects in the recording editor

Press **F** to open **Effects**. Select a passage first, or clear the
selection to process the entire edit. Under **Add effect**, choose Gain,
Limiter, Compressor, 5-Band EQ, Speech Denoise or an installed VST3 effect.
The list runs from top to bottom after cuts, fades and clip gain. You can
stack up to 32 effects. Use the arrows to reorder them, **Bypass** to switch
one off, and **Use selection** or **Full edit** to change its range. Ranges
follow the audio through cuts and trims.

Adjust a built-in effect and press **Preview** or **Space** to hear the
draft. **Apply** saves the settings. **Discard** restores the last
saved values. A draft is lost when you close the editor. Normalizing with
effects enabled adds a gain stage at the end of the chain.

On macOS the editor scans `/Library/Audio/Plug-Ins/VST3` and
`~/Library/Audio/Plug-Ins/VST3` without executing plug-ins. Use native
Apple silicon effects on Mac and x64 effects on Windows. The editor supports
stereo input and output at 48 kHz. Only load software you trust. Plug-ins
have your file access.

**Audition a VST3 effect**

1. Select a passage, turn on **Loop** and press **Space**. Add a VST3
   effect or click **Open plug-in…**. Its native controls appear below
   the waveform. The first load can take a moment.
2. Adjust the controls while listening. **Bypass** temporarily skips the
   effect. **Enable** brings it back. Press **Space** to pause or resume.
3. Scroll inside a large panel or choose **Pop out** for a separate
   window. Click **Dock** or the window close button to return it to the
   editor. The same plug-in keeps running as you move it.
4. Click **Close & save** to keep your settings and enable export.
   Playback can continue. **⌘Z** on macOS or **Ctrl+Z** on Windows undoes the change.

When reopening a recording, choose **Load plug-in** for each plug-in
you trust, or **Load & open…** to go straight to its controls. Bypass
or remove unavailable plug-ins to continue.

On macOS and Windows, each recording editor runs in its own process. If a
plug-in crashes, you can reopen the recording from the library. Unsaved
adjustments may be lost, but recording continues in the main app. On
macOS the main app plays the preview to exclude it from system capture.
Windows excludes the entire process tree, including the editor.

With VST3 enabled, preview streams through the chain in real time. The
waveform shows the edit before the effects. Seeking and loop restarts
reset processor history, so a reverb or compressor may sound different
than when played from the beginning. Effects end at their range boundary,
including reverb and delay tails.

Export and normalization render the chain offline. Built-in effects alone
also use an offline preview cache. Allow space for temporary 32-bit float
stereo WAVs. The full edit must fit the WAV size limit (about 3 hours
6 minutes at 48 kHz). You can cancel processing and retry.

## Sharing a session

In **Sessions**, open the **…** menu on a session and choose **Export session…**.
You can also use the file button in the editor while a session is running.
The JSON file contains the current modules, positions, connections, names and
parameters. It can include app and device names and custom recording folder
paths. It excludes audio, the takes library and global settings.

Click **Import…** next to **New session** to open a JSON file as a new,
stopped session. Session files can be up to 4 MiB. Repeated imports get
numbered names and independent IDs.
For sessions with custom recording folders, choose between those paths and
your default folder. Check device selections when moving to another Mac.

## Installation and updates

Download the latest published macOS ZIP from
[GitHub Releases](https://github.com/itsoltech/audio-recorder/releases/latest),
unzip it and move `Audio Recorder.app` to Applications.

On macOS and Windows, open **Sessions → Settings → Automatically check for
updates**. Choose **Never** (the default), **Hours** (use − and + to set
1–23 hours), **Daily**, **Weekly** or **Monthly**. The first check runs
when you enable it. If a check falls due while the app is closed, recording
or saving, it runs when the app is open and idle again.

Automatic checks only fetch signed release information from GitHub.
When an update is available, Sessions shows its version and an **Update…**
button. **Later** hides the notice for that version until you restart
the app. You can still update from Settings. Nothing installs automatically.

For a manual check, choose **Check for Updates…** in Settings or in the
**Audio Recorder** menu on macOS. Stop all sessions, wait for the last take
to finish saving and close recording editors before installing. If recording
starts during a download, the app postpones the restart.

Recordings and session data stay on your computer. Local macOS builds omit
the update controls unless configured with a Sparkle public key and release repository.
See [Publishing releases](docs/releases.md) for setup and local tests.

## Windows 11 x64

Download the ZIP ending in `-windows-x64.zip` from the
[latest release](https://github.com/itsoltech/audio-recorder/releases/latest).
Extract the whole ZIP to a writable local folder and run **Audio Recorder.exe**
as a standard user. The EXE has no Authenticode signature. Windows may
show an unknown publisher warning.

To build from source, use the x64 MSVC Rust toolchain, Visual Studio Build Tools with **Desktop
development with C++**, the Windows SDK (including `rc.exe` and `fxc.exe`)
and CMake. In Developer PowerShell, run these commands from the repository root.

```powershell
cargo run --locked -p audio-recorder
# Build the optimized executable with the Windows icon and package a local ZIP.
.\scripts\bundle-windows.ps1
```

In **Sessions**, use **Quick Record** or create a session to route audio
manually. **App Source** captures a running application and its children
through WASAPI. Select the app again if its executable changes. **System
Mix** excludes Audio Recorder and its child processes. Both require
Windows build 20348 or newer. For a microphone, allow desktop apps in
**Settings → Privacy & security → Microphone**.

Use **Ctrl+L** to open the library, **E** to edit a recording and **Ctrl+E**
to export. The editor scans the system and per-user Common Files folders
for VST3 effects, normally `%CommonProgramFiles%\VST3` and
`%LOCALAPPDATA%\Programs\Common\VST3`. Use **Pop out** to move an effect
to its own window and **Dock** to bring it back. See
[Effects in the recording editor](#effects-in-the-recording-editor).

Open **Sessions → Settings → Check for Updates…** to check GitHub.
When a newer version is available, stop recording, wait
for saving to finish and close the recording editors. **Download and Restart**
verifies the signed release information and the EXE before replacing the
portable app. The updater leaves the library and audio files in place.

Run `cargo test --locked --workspace` for the automated tests. The optional
command below plays two quiet tones for three seconds and checks that
application capture includes only the selected source. It does not open the
microphone. On a quiet test desktop, set `$env:AR_TEST_SYSTEM_MIX = "1"` to
also test the system mix in memory. This reads all other system audio.

```powershell
cargo test --locked -p ar-capture --test windows_loopback -- --ignored
```

## macOS requirements

- macOS 15 or later
- [rustup](https://rustup.rs); it installs the toolchain pinned in
  `rust-toolchain.toml` (Rust 1.99.1 with rustfmt and clippy)
- Xcode Command Line Tools (`xcode-select --install`)
- CMake, which builds the bundled libopus (`brew install cmake`)

## Build and run on macOS

```sh
scripts/bundle-macos.sh debug    # target/debug/Audio Recorder.app
scripts/bundle-macos.sh          # target/release/Audio Recorder.app
open "target/debug/Audio Recorder.app"
```

Edit `crates/app/resources/AppIcon.icon` in Apple Icon Composer. With Xcode
26 or newer, local builds compile the Liquid Glass icon and the matching
macOS 15 `.icns`. After editing the icon or changing the deployment target,
run `scripts/prepare-icon.sh --refresh` on a Mac with Xcode 26+ and commit
`crates/app/resources/CompiledIcon` along with the source. GitHub Actions
and Command Line Tools builds verify the checksums and use these resources
because the Apple asset compiler can crash on virtual machines.

Start the app from the bundle rather than with `cargo run`: macOS grants
audio permissions to a signed bundle whose `Info.plist` explains why it
needs them. The script signs with the identity in
`MACOS_SIGNING_IDENTITY`, or with the first Apple Development identity in
the keychain. Without one it signs ad hoc; such a signature changes with
every build, and macOS then denies audio capture without asking again.

On first use macOS asks for two permissions:

- Microphone, for Input modules
- System audio recording, for App Source and System Mix (System
  Settings, Privacy & Security, Screen & System Audio Recording)

## Where files go

| What | Where |
| --- | --- |
| Sessions, settings, logs | `~/Library/Application Support/dev.audio-recorder.audio-recorder/` |
| Recordings | `~/Music/audio-recorder/`, or the folder set in settings or on a File Recorder |

Logs rotate at 10 MB, keeping five older files. `RUST_LOG` sets the log level,
for example `open --env RUST_LOG=debug "target/debug/Audio Recorder.app"`.

## Development

```sh
cargo fmt --all
cargo clippy --workspace --all-targets
cargo test --workspace
cargo deny check licenses
```

Warnings are errors: the lint policy lives in `[workspace.lints]` in the
root `Cargo.toml` and covers clippy's `pedantic` group and a few
restriction lints. To silence a lint in one place, use
`#[expect(lint, reason = "...")]`, not `allow`. CI runs formatting,
license, clippy and test checks on macOS 15. Windows CI checks the MSVC
build and runs the native tests on main and release tags.

Tools that need no audio devices or permissions:

```sh
# Audio core end to end with simulated devices on skewed clocks:
# source, engine, recorder and output, then a continuity check
cargo run -p ar-smoke

# Offline analysis of recordings
cargo run -p ar-analyze -- continuity take.wav --freq 1000
cargo run -p ar-analyze -- sync a.wav b.wav
cargo run -p ar-analyze -- denoise clean.wav processed.wav
```

A self-test records system audio for a few seconds into
`$TMPDIR/ar-selftest`, logs the result and quits. `AR_SELFTEST_APP`
records one application instead, given by bundle id or executable name.

```sh
open -n --env AR_SELFTEST=5 "target/debug/Audio Recorder.app"
open -n --env AR_SELFTEST=5 --env AR_SELFTEST_APP=com.apple.Music "target/debug/Audio Recorder.app"
```

## Workspace

| Crate | Contents |
| --- | --- |
| `crates/app` | The GPUI application: windows, graph editor, inspector, takes |
| `crates/graph` | Session model: modules, connections, validation, JSON format |
| `crates/engine` | Real-time engine per session with drift-corrected endpoints |
| `crates/capture` | Core Audio process taps, cpal input and output devices |
| `crates/dsp` | Processing modules, allocation-free in the audio thread |
| `crates/recorder` | WAV, FLAC and Ogg Opus writers with crash recovery |
| `crates/library` | Paths, settings, session files and the recordings index |
| `tools/smoke` | End-to-end run of the audio core without devices |
| `tools/analyze` | Continuity, sync and denoise analysis of audio files |

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. The fonts and icons bundled with the app keep their own
licenses, listed in [NOTICE](NOTICE).

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
