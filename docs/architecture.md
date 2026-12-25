# Architecture and productivity shell plan

A short map of the code, written before the productivity features were added, and the plan they follow. It is meant for whoever changes the code next.

## How Lightbar is built

- **One UI thread.** `main.rs` runs a single message loop. The bar (`bar.rs`), Start (`start.rs`), quick settings, calendar, tray overflow and previews are plain Win32 windows drawn with GDI. State lives in `thread_local` cells; the rule everywhere is never to call Windows while a cell is borrowed, because Windows may call back into the same window.
- **Few other threads.** The low-level keyboard hook has its own (`keyhook.rs`) and only posts messages to the bar. One worker queries the Windows Search index. Slow work (Wi-Fi, OCR, AI, restoring a workspace) runs on short-lived threads that post a message back.
- **Event-driven.** Window list, volume, network, battery and tray change through Windows' own notifications. There is no polling loop to add work to.
- **Settings** are `key=value` lines in `%APPDATA%\Lightbar\settings.txt`, written atomically. Keys that a version does not know are kept, so adding a key needs no migration and going back a version loses nothing. Larger things have their own text file (`shortcuts.txt`, `zones.txt`, `workspaces\*.txt`).
- **Watchdog.** A second small process restarts Lightbar and brings the Windows taskbar back if that keeps failing. New features must not block the UI thread, or the watchdog will take it for a hang.
- **Two modes.** Next to Explorer (normal), or instead of it (`--shell-test`, `--install-shell`). Toasts, Task View, on-screen levels and Lightbar's own virtual desktops exist only in the second.

## What was already there

| Asked for | Already in the code | So the work is |
|---|---|---|
| Command center | Start's search: apps, settings, files, web, AI | a palette with commands of every kind, using the same catalog, index worker and launch code |
| Workspaces | `workspace.rs`: save, reuse or start apps, place windows, assign desktops; placement kept over sleep | rename, delete, folders and addresses, a clear report of what could not be restored |
| Workflows | nothing | new, on top of the command actions |
| Activity timeline | window events in `bar.rs`, Start's recent files | new, off by default |
| Cross-app actions | `dragdrop.rs`, `paste.rs`, `textext.rs`, jump lists | quick actions for a dropped or copied file, link or text |
| Contextual taskbar | foreground tracking in `bar.rs` | configurable rules that only show buttons |

Task View, zones, snapping, previews and jump lists stay as they are.

## Milestone 1: Command Center

`src/command/`:

- `mod.rs`: `Provider`, `Command`, `Action`, `Query`. A provider gets a query and a read-only snapshot (`Data`) and returns rated commands. It never calls Windows, so it is quick and can be tested without a window.
- `providers.rs`: apps, open windows, workspaces, system values, fixed commands, Windows settings, files, web, AI. **A new feature becomes searchable by adding one provider to `ALL`.**
- `fuzzy.rs`: ranking in fixed tiers (exact, start of the name, start of a word, initials, inside, scattered letters, one typing mistake).
- `history.rs`: identifiers of the last 20 commands. Never typed text, files, window titles, addresses or AI questions.
- `ui.rs`: the popup. It is created on opening and destroyed on closing. While closed there is no window, timer or thread.

Affected elsewhere: `start.rs` shares its catalog, index worker and launch code; `keyhook.rs` and `shortcuts.rs` have the new shortcut; `settings.rs` two keys; `bar.rs` a submenu; `uia.rs` describes any popup to screen readers instead of only Start.

Decisions:

- The palette is not a second Start menu. Start stays the place to browse; the palette acts.
- Sign out, restart and shut down need a second Enter.
- The palette has no fade-in, so that it is there at once.
- AI is one more row at the end, shown only when it has been set up. Everything else works offline.

## Plan for the next milestones

Each is its own pull request and leaves the earlier features working.

2. **Workspaces**: extend the recipe format with `folder =` and `url =` lines (older recipes stay valid), rename and delete with confirmation, a result that lists what could not be restored. Logical workspaces stay separate from Windows' virtual desktops, which have no public interface for creating or arranging them.
3. **Workflows**: text files with one action per line, run step by step on a worker thread, with cancel, status and errors. Actions come from a fixed list. Anything that runs a program with arguments, or closes something, asks first.
4. **Activity timeline**: off by default, local, fed by the window events the bar already receives. Pause, clear, excluded apps and title words. No keystrokes, screenshots or clipboard.
5. **Cross-app actions**: actions for dropped or copied files, links and text, through Windows' own file associations.
6. **Contextual taskbar**: fixed, visible rules (which buttons for which app). It shows buttons and never starts anything by itself.

## Limits

- Browser tabs and the inner state of apps cannot be restored; apps offer no general interface for it.
- Windows of programs running as administrator cannot be moved or read by Lightbar.
- Changing the brightness works for the built-in display only.
- Automated tests run on Windows 11 ARM64 in CI, without a user at the screen. Look, focus, shortcuts, Narrator, several displays, touch and shell mode need a check on a real device.
