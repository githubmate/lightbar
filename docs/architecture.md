# Architecture and productivity shell

A short map of the code, begun before the productivity features were added, and how each of them was built. It is meant for whoever changes the code next.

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

## Milestone 2: Workspaces

`workspace.rs` keeps its recipe files and gets more lines: a display number (`left@2`), `folder | …`, `url | …` and `others | minimize`. Older recipes stay valid; an older Lightbar skips the new lines.

- Saving, renaming, editing, deleting and adding a window are commands of the workspace provider, so there is no separate window to manage them. The bar menu opens the palette with the command already typed.
- Replaced and deleted recipes go to the recycle bin.
- Restoring runs on its own thread, a newer restore ends an older one, and the result comes back to the UI thread as a note (`notice.rs`, a window that exists only while it is visible).
- File Explorer's folders come from the documented `IShellWindows`, asked on a thread of its own with a time limit, because Explorer may hang.
- `folder` lines only open folders and `url` lines only `http(s)`, so neither can start a program.
- `shortcuts.txt` accepts lines with a name (`workspace Coding = Win+Alt+F1`). The same mechanism is meant for workflows.
- A workspace is a list of windows that Lightbar manages. Windows' virtual desktops have no public interface for creating or arranging them, so Lightbar does not pretend to control them; in shell mode a recipe uses Lightbar's own desktops.

## Milestone 3: Workflows

`workflow.rs` reads, runs and reports; `named.rs` holds what workspaces and workflows share (one text file per name, rename, recycle bin, shortcut that follows the name).

- **An action is one row in `ACTIONS`**: a key and a function that turns the value into a step. Reading, running, cancelling and reporting do not change for a new one.
- Steps run in order on a thread that exists only during the run. Work for the UI thread goes there as a message; the UI thread never waits for a workflow, so the watchdog is not affected.
- Values such as volume or night light use the same code as the Command Center.
- A step with a risk (command line, program file, closing windows) has to be confirmed before every run. The confirmed list is compared with the file again at the start.
- `app` starts an app only if the name is exact or fits a single app. It never picks one of several.
- An unknown line is reported and skipped, or stops the start with `on_error = stop`.
- A step counts as done when Windows accepted it. Whether an app then finished loading is not known; `place` waits for its window.

## Milestone 4: Activity timeline

`activity.rs` records, stores and groups; the timeline is a second page of the Command Center window, so keys, screen reader, scaling and drawing are shared.

- **Off until the user switches it on.** While off, a foreground event costs one look at the settings.
- **Recorded**: start, duration, program and title of the window in front, and restored workspaces. Never keystrokes, screenshots, clipboard or addresses.
- **Events only**: the foreground and title events the bar already gets, plus lock, standby and exit, which end the current entry. No timer, thread or polling.
- **Local**: one text file per day in `%APPDATA%\Lightbar\activity`, written in batches of 20, on lock, standby and exit, and when the timeline opens. A crash loses at most the last batch. No code sends these files anywhere and the AI assistant does not read them. They are not encrypted; anyone with access to the Windows account can read them.
- **Left out**: private browser windows (recognised by their title), password managers and sign-in windows always; more in `activity-exclude.txt`.
- **Going back** to an entry activates its window, another window of the program, or starts the program. The document or page itself is not reopened, because apps do not expose it.
- Lightbar does not check whether someone is at the PC: the time runs until another window comes to the front, the PC is locked or goes to sleep.

## Milestone 5: Cross-app actions

`send.rs` hands files to apps; `dragdrop.rs` decides what the bar accepts. Lightbar passes on paths and never opens, moves or deletes the files.

- **Drop on an app button**: the app opens the files, running or not. Resting on the button for half a second still brings its window to the front, to drop them there.
- **Drop on a free part of the bar**: the Command Center opens a "Send to" page with the apps Windows recommends for the type (`SHAssocEnumHandlers`), every other app by typing, matching workflows, and a few file commands. Copied files and a file found in the Command Center (Ctrl+O) lead to the same page, so it works without a mouse.
- **Only copy or link** is offered to the source of a drag, never move, because the source would then delete the files.
- **Consoles and script hosts** (`runs_files`) take nothing by dropping or searching, because they would run the file. File Explorer takes only folders.
- **Workflows are the extension point.** `files = .png .jpg` offers one for files, `for = code.exe` puts it into the right-click menu of an app, and `{files}`, `{file}` and `{folder}` stand for what was dropped. A program can add an action by putting such a file into the workflows folder. Nothing in it runs without the user choosing it, and command lines, with the real paths in them, are confirmed every time.
- Lightbar does not read app data and has no integrations of its own with particular apps.

## Milestone 6: Contextual taskbar

`context.rs` decides, `bar.rs` lays out and draws.

- **Fixed rules.** Developer apps get a terminal, media apps previous/play/next, call apps the microphone. A workspace that is open adds its project folder (its first `folder` line), which the terminal then uses too. Workflows add themselves with `for = program.exe` or `in_workspace = name`. The same app in the same workspace always shows the same buttons.
- **Only free space.** `context_places` works on the finished layout, between the app buttons and the notification area. No other button moves, grouping and previews are untouched, and if not all contextual buttons fit, none is shown. At most five.
- **Nothing runs by itself.** If the buttons change between pressing and releasing the mouse, the click does nothing.
- **Events only.** They are worked out on the foreground event. Workflow files and `context.txt` are read again only when their times change. Windows owned by Lightbar keep the context they were opened in.
- **Dragging files** outlines the apps registered for the type (`send::programs`, asked once per drag and remembered for the last type).
- **Command Center**: workflows of the app in front come first.
- Every kind has its own switch (`context_*` in settings.txt); the app lists are in `context.txt`.
- "Workspace open" means: restored with Lightbar since it was started, and no other one since. Windows does not know Lightbar's workspaces, so closing its windows does not end it.
- Media buttons send the media keys. Windows decides which player gets them, usually the one that played last.

## Limits

- A workspace reuses any open window of the same program; it cannot tell two browser profiles or two documents apart.
- Browser tabs and the inner state of apps cannot be restored; apps offer no general interface for it.
- Windows of programs running as administrator cannot be moved or read by Lightbar.
- Changing the brightness works for the built-in display only.
- Automated tests run on Windows 11 ARM64 in CI, without a user at the screen. Look, focus, shortcuts, Narrator, several displays, touch and shell mode need a check on a real device.
