# VoiceKey — personal fork (branch `history`)

Fork of [J3n5en/voicekey](https://github.com/J3n5en/voicekey) at tag `v1.6.1`, kept for one user on Windows.
Remote `fork` = https://github.com/0hickenduck/voicekey. Upstream is untouched; nothing is sent upstream.

## What this branch adds

| Commit | Change |
| --- | --- |
| `e7de878` | Transcription history: every text that reaches the input field is appended to `%APPDATA%\VoiceKey\history.jsonl` (`ts` ms, `text`, `channel`, `lang`, `alts` = the other engines' finals in multi-engine mode). Settings → 历史 page: search, click to copy, open folder, on/off (`history` setting, default on). Code: `app/src-tauri/src/history.rs`, three call sites in `controller.rs` |
| `7d74258` | `.github/workflows/build-windows.yml`: unsigned Windows build on every push to `history` (the upstream Release workflow needs the author's updater signing key) |
| `bd20cfe` | Compact overlay: pick panel 400 px, no header/footer/logos/state dots, five-bar level meter (`app/src/lib/Bars.svelte`) in the selected row; HUD capsule 34 px. History records the language mix (`mix`, e.g. `zh+en`, languages with >= 15% share) |
| `8b5695f` | Pick panel pinned to the bottom center of the screen the user is typing on (no longer follows the caret) |
| (next) | Re-paste: the tray menu lists the last 3 history entries (click = copy); `pasteShortcut` (default Meh+V = Ctrl+Alt+Shift+V, settable on the 快捷键 page) pastes the latest entry once all modifiers are released. Needs history on |
| (next) | Middle click (`middleClick`, default on; swallowed system-wide) = tap to dictate. Mouse sessions always open the pick panel, don't capture keys, and paste into the window the user last left-clicked before clicking a candidate (click-to-place). Right-click the panel cancels. Windows only (low-level mouse hook in `crates/platform/src/win.rs`) |
| (next) | Minimal restraint pack. **Silence**: auto-stop range 1–15 s (was 1–5; slider also shown when only middle click is on); before the first word it waits `max(8 s, setting)` instead of a fixed 8 s; past half the limit a 2 px line on the panel/HUD bottom edge shrinks right→left (one `quiet` event per crossing, no per-frame updates); when the mic stops the selected row's highlight fades. A pick session where every engine ended empty/failed closes itself after 1.5 s (guarded by gen/token, so a resume or a new session isn't killed). **Keys**: the keyboard pick panel only takes 1–9 / Enter / ↑↓ / Esc with no extra modifier and while the start window (`GetAncestor(GA_ROOTOWNER)`) is still in front; Shift+Enter, Ctrl+1, Esc elsewhere pass through untouched. Esc never cancels a middle-click session (right-click the panel). **Cancel**: text of a cancelled session (Esc / right-click) is kept in memory only — tray `↩ 刚取消：…` (click = copy) and the paste shortcut picks it if newer than the last history entry. It is *not* written to `history.jsonl`. **Updates**: in-app update checks/installs are off (`update.rs` `ENABLED`); the settings page says so |

## Build and install

- Push to `history` → GitHub Actions builds in ~11 min (runs `cargo test -- history hotkey settings controller` first). Download:
  `gh run download <run-id> --repo 0hickenduck/voicekey -n VoiceKey-history-windows -D <dir>`
  (local copies in `D:\VibeCoding\voicekey-builds\`).
- Local builds need Visual Studio Build Tools (C++), not installed on this PC.
- Install: quit VoiceKey from the tray, run the NSIS `*-setup.exe` (unsigned: SmartScreen → More info → Run anyway).
  It installs over the upstream build; settings and history stay in `%APPDATA%\VoiceKey`.
- In-app updates are disabled in this fork: the updater endpoint (`tauri.conf.json`) still points at upstream releases,
  which would replace this build. Builds older than the restraint pack still show upstream updates — decline them.

## Who uses the history

The language pipeline (`C:\Users\libowen\Tools\language-pipeline`) reads `history.jsonl` once a week and updates the
user's feedback note on their English/Japanese (`langpipe voice-feedback`, its `docs/tasks/06-voice-feedback.md`).
Entries that reach it: `lang`/`mix` with en or ja; `alts` that differ from `text` are used as pronunciation leads.
