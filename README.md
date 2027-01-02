# Lightbar (ARM64 stability fork)

> **This is a fork of [SauerExe/lightbar](https://github.com/SauerExe/lightbar)** aimed at a minimal, leak-free build for native Windows 11 ARM64 (`aarch64-pc-windows-msvc`). The animated glow edge has been removed, and the Task Manager button shows live memory use instead of CPU. The optional AI assistant and the optional Claude/Codex usage display are kept; they are the only parts that make network requests, and only after they have been switched on. An experimental `--shell-test` mode runs Lightbar without Explorer, including its own toast display. The measurements below are upstream's (x64) and have not been repeated for this fork yet.

A lightweight replacement for the Windows 11 taskbar and Start menu, written in Rust.
Plain Win32 + GDI, no UI framework, a single ~650 KB executable using about 7 MB of RAM.

![Lightbar demo](docs/demo.gif)

<p>
  <img src="docs/screenshots/start-search.png" width="420" alt="Start menu search">
  <img src="docs/screenshots/quick-settings.png" width="300" alt="Quick settings">
  <img src="docs/screenshots/calendar.png" width="280" alt="Calendar">
</p>

> **Status: experimental hobby project.** It runs as a daily driver on one machine, but it is young and not widely tested. The user interface is currently in German.

## Why Lightbar?

Honest answer, based on what was measured and built – including where it is *not* better.

**1. Search – clearly better**
- Windows 11 search is a web page in an embedded Edge browser (WebView2): **~134 MB**.
- Lightbar's search is drawn natively and opens instantly. Taskbar, Start menu and search together use **~7.6 MB**.
- No Bing web results, no ads. Web search goes to DuckDuckGo – and only when you click it.

**2. A Start menu without Microsoft's extras**
- No promoted apps or "recommended" ads – "Recommended" shows only your own recently opened files.
- **Presentation mode** hides your name, files and history with one click – handy for streaming. Windows has nothing like it.

**3. Features Windows doesn't have**
- Claude / Codex usage right in the taskbar
- Task Manager button with a live memory meter
- Mouse wheel over the speaker icon changes the volume; over an app it cycles through its windows
- ISO week numbers in the calendar
- Tray icons in the accent colour for a calm look

**4. You're in control**
- Microsoft changes the taskbar with updates and has removed a lot in Windows 11. Lightbar only changes when you want it to, and anything missing can be added.
- Open source, with honestly measured numbers.

**Where Lightbar is *not* better**
- **Idle CPU:** on par with Windows (≈1.0 vs ≈1.4 ms/s), no real lead.
- **Total memory:** Windows' shell processes keep running in the background, so Lightbar's ~7 MB come on top.
- **Maturity:** Windows is tested on millions of PCs; Lightbar is brand new. Multi-monitor and touch are not yet tested on real hardware.
- **Missing:** its own notification centre, widgets, app-defined tasks in jump lists.

**In one sentence:** Lightbar is not leaner than the Windows taskbar – but its search is lighter and faster, and it gives you features and freedom that Windows doesn't.

## Features

- **Taskbar** – apps grouped by AppUserModelID like Windows 11, pinning, drag & drop reordering, live window previews (DWM thumbnails) that stay open while you close several windows, pointing at a preview also shows that window in its place on screen with a frame in the accent colour, even when other windows cover it (nothing is activated or moved; a minimised window is shown where it will reappear, from the still picture Windows keeps of it), Win+1…9, middle-click for a new instance, mouse wheel to cycle a group's windows, jump lists (recent and frequent files) in the right-click menu
- **Start menu** – all apps including Store apps, pinned apps, recently used files, search across apps, settings and files (Windows Search index), web search fallback, power and account menus; right-click an app to pin it, run it as administrator, open its page in Windows Settings (Store and other packaged apps) or uninstall it
- **Command Center** – Win+Alt+Space opens a keyboard-first palette over the current app: start apps, switch to open windows, open workspaces, files and Windows settings, and run commands such as `volume 30`, `brightness 60`, `mute`, `night light` or `lock` (English and German). Fuzzy matching finds `vsc` or a mistyped name. Tab jumps between sections, Ctrl+Enter starts an app as administrator, Esc goes back; signing out, restarting and shutting down need a second Enter. Works offline; web search and the optional AI are only used when you pick their row. Remembers which commands you used last (never what you typed, files or window titles) in `%APPDATA%\Lightbar\commands.txt`; right-click the bar → *Command Center* to turn it off, stop remembering or clear the history (`command_center=` and `command_history=` in settings.txt; the shortcut is `command_center` in shortcuts.txt)
- **Keyboard** – Win opens the Start menu; Win+S search, Win+X power-user menu, Win+A quick settings, Win+T moves keyboard focus into the taskbar (arrow keys, Enter, context-menu key, Esc)
- **Crop and Lock** – Win+Ctrl+Shift+T, then drag a region of the active window: it stays as its own small live window (DWM thumbnail, no pixels copied; nothing runs while no crop window is open). Drag it by its content, resize keeps the aspect ratio, double-click shows the original window, *Always on top* (on by default) is in its window menu; it closes when the original window closes. Esc or right-click cancels the selection
- **Screen readers** – UI Automation provider: the taskbar is exposed as a toolbar whose buttons have names, descriptions and can be invoked (Narrator, NVDA)
- **System tray** – takes over the notification-area icons, overflow flyout that respects Windows' "show icon" settings, optional icons in the accent colour; middle clicks, apps' own hover popups and the keyboard focus after Esc work as with Explorer
- **Quick settings** – Wi-Fi (with a network list on the „>“: connect, enter a password for a new network, disconnect), Bluetooth (with a page to connect paired audio devices), airplane mode, night light, mobile hotspot, accessibility (Magnifier, Narrator, Live captions, Sticky keys), live captions, nearby sharing, cast, project, studio effects and shared audio (open Settings), volume slider, microphone, battery with power mode
- **System tray icons** – Bluetooth (while on) and Safely Remove Hardware (while a USB/SD drive is plugged in), like Explorer's
- **Calendar flyout** with ISO week numbers
- **Task Manager button** with a live memory meter
- Subtle animations (popups, button indicators)
- **Claude / Codex usage** (5-hour and weekly limits) – optional, off by default, see notes
- **Presentation mode** for streaming or screen sharing – hides your name, recent files, file search results and usage
- **Follows your Windows settings** – taskbar alignment (left or centred, also where the Start menu opens) and "Show my taskbar on all displays"
- **Multiple monitors** – taskbars on other displays show Start, apps and the clock, like Windows; choose per display which ones get a taskbar and whether new displays get one (right-click → Bildschirme); flyouts open on the display you clicked; full-screen apps hide only the taskbar on their display
- **Small and portrait screens** – when space runs out, tray icons move into the overflow, the usage display hides, buttons get narrower, and remaining apps go behind a "…" button instead of overlapping
- **Size and clock style** – right-click → Größe: small, normal, large or extra large (Automatic follows Windows' "small taskbar buttons"); right-click → Uhr or right-click the clock: time and date, time only, with weekday, or without year, seconds, font (Segoe UI Variable, Segoe UI, Bahnschrift, Cascadia Mono, Consolas – only installed ones are offered) and bold time
- **Position and text size** – right-click → Position: bottom, top, left or right (Automatic follows Windows; in shell mode there is no Windows setting for it, so choose it here); right-click → Text size: 80–150 % for the clock and the bar's other text. Text never grows past what still fits two clock lines, so at size Small only smaller steps change anything; pick a larger bar size for larger text
- **Full-screen mode and window frames** – right-click → Windows → Full-screen mode shows every resizable app window without its title bar and borders, filling the screen above the bar (dialogs and fixed-size windows keep theirs). Win+Shift+F (change it in shortcuts.txt as `fullscreen`) does the same for the active window but covers the whole screen, so the bar hides like for any full-screen app; press it again to get the title bar back. Corners (square, rounded, slightly rounded), border (accent colour or none) and title bar (accent colour or dark) can be set for all app windows (Windows 11). Lightbar keeps no list for this: a window's original style is stored on the window itself and disappears with it, so windows can be restored even after Lightbar restarts. Everything goes back to normal when Lightbar exits. Windows of apps running as administrator are left as they are, and Store (UWP) apps are not put into full-screen mode
- **Colors** – right-click → Colors. *Follow Windows colors* (default) uses what Windows uses for its own taskbar (Settings → Personalization → Colors): light or dark Windows mode, accent color, "Show accent color on Start and taskbar", and contrast themes; changes apply at once. *Lightbar dark* and *Lightbar light* are Lightbar's own colors and ignore Windows. Applies to the bar, its popups and menus; `color_theme=windows|dark|light` in settings.txt. App window frames (above) always use the Windows accent color
- **Transparency** – right-click → Transparency: off, 10, 20, 30, 40 or 50 %; `bar_transparency=0…70` in settings.txt for other levels. Applies to the whole bar, text and icons included; at 0 % the bar is not a layered window and costs nothing extra
- Hides the Windows taskbar while running and restores it on exit; maximised windows and full-screen apps are handled. With auto-hide on, resting the mouse at the screen edge also reveals the bar over a full-screen browser or Electron app (F11); games stay undisturbed
- **Watchdog** – a small companion process restarts Lightbar if it crashes or stops responding, and brings back the Windows taskbar if that keeps failing, so you are never left without a taskbar
- Start button: Lightbar orb, Windows logo or Tux (right-click → Startsymbol)
- Your Windows account picture in the Start menu, with the initial as fallback (right-click → Startmenü → Profilbild anzeigen; hidden in presentation mode)

How the code is organised and what is planned next: [docs/architecture.md](docs/architecture.md).

## Performance

Lightbar is event-driven: when nothing happens it does almost nothing (no polling of volume, network, battery or the window list). Measured idle on the author's machine, 90 s per scenario, all other apps closed, clock with seconds enabled. CPU is reported in milliseconds of CPU time per second; Windows counts CPU time in 15.6 ms steps, so treat small differences as noise.

| | CPU (Explorer + Start/Search hosts + Lightbar) | Lightbar itself |
|---|---|---|
| Windows 11 taskbar | 1.4 ms/s | – |
| Lightbar (upstream, glow off) | 1.7 ms/s | 1.0 ms/s · 7 MB |

Lightbar is on par with the Windows taskbar. Windows' own shell processes (Explorer, Start menu host, search host) keep running in the background, so total memory goes up by Lightbar's ~7 MB rather than down.

### What Windows 11 is built with

A common assumption is that the Windows 11 taskbar is written in JavaScript. Checked on Windows 11 24H2 (build 26100):

| Windows 11 component | Technology | Private memory |
|---|---|---|
| Taskbar (`explorer.exe`, `Taskbar.View.dll`) | native C++ with XAML | part of Explorer |
| Start menu (`StartMenuExperienceHost.exe`) | native C++ with XAML | ~150 MB |
| **Search** (`SearchHost.exe`) | **web UI in an embedded Edge browser (WebView2, HTML/JavaScript)** | **~134 MB** (94 MB host + 41 MB WebView2) |
| **Lightbar** (taskbar + Start menu + search) | native Rust, Win32 + GDI | **~7.6 MB** |

So the taskbar itself was never JavaScript – which is why Lightbar is only on par there. Search is where it differs most: Lightbar replaces a web page in an embedded browser with a natively drawn list that opens instantly. Windows keeps `SearchHost.exe` running in the background regardless, so that memory is not freed – it just goes unused.

## Install

Download `lightbar.exe` from the [releases](../../releases) or build it yourself:

```
cargo build --release
target\release\lightbar.exe --install
```

`--install` copies the executable to `%LOCALAPPDATA%\Programs\Lightbar`, adds it to autostart and starts it (a running instance is closed first). Autostart is a scheduled task "Lightbar" that runs when you sign in, with the Run registry key as a fallback.

| Command | Effect |
|---|---|
| `lightbar.exe --uninstall` | stop, remove autostart (task and Run key), restore the Windows taskbar |
| `lightbar.exe --restore` | only restore the Windows taskbar (e.g. after a crash) |
| `lightbar.exe --usage-test` | query usage once, write the result to `%APPDATA%\Lightbar\usage-test.txt` |
| Bar menu → *Workspaces* | *Save current layout* or *Save as…* writes a recipe (`%APPDATA%\Lightbar\workspaces\*.txt`): per virtual desktop, each window's place (left/right/max/… or % of the screen, `@2` for display 2), exe and command line (e.g. a browser `--profile-directory`, or edit in `wt.exe -d "D:\folder"` for a terminal folder). Choosing a saved workspace reuses open windows or starts the apps, places them, brings them to the front, and a short note says what could not be opened. File Explorer windows are saved with their folder. Lines you can add: `folder \| D:\Projects`, `url \| https://example.com`, `others \| minimize` (minimise windows that do not belong to it). In the Command Center: `workspace <name>`, `save workspace <name>`, `rename workspace <a> to <b>`, `edit workspace <name>`, `add to workspace <name>` (the active window), `delete workspace <name>`. Deleting and replacing ask first, and the old recipe goes to the recycle bin. Own shortcut: a line `workspace <name> = Win+Alt+F1` in shortcuts.txt. Workspaces are Lightbar's own lists of windows, not Windows' virtual desktops. Window positions are also remembered when the laptop goes to sleep and put back after wake-up if Windows moved them. Browser tabs and what was open inside an app aren't saved, and windows of apps running as administrator can't be |
| Bar menu → *Workflows* | Named lists of steps that run one after the other (`%APPDATA%\Lightbar\workflows\*.txt`, one `action = value` per line). *New…* opens a file in Notepad that explains every action: start an app, open a folder, file, address or Settings page, restore a workspace, place, minimise or close windows, run a command line, wait, set volume, brightness, mute, microphone, night light, power mode, keep awake, taskbar hiding and presentation mode, show a note. *Add examples* adds Coding, Meeting and Focus Mode to start from. Run one from the menu, with `workflow <name>` in the Command Center, or with its own shortcut (`workflow <name> = Win+Alt+F2` in shortcuts.txt). While it runs, both places show the current step and can stop it; a note tells you at the end what did not work. Steps that run a command line or a program file, or close windows, are listed and need a second Enter before every run. Windows has no public way for apps to switch Do Not Disturb, so `settings = quiethours` opens its page instead |
| Drag files onto the bar | Drop them on an app's button to open them with that app, running or not; rest on the button for half a second to bring its window to the front instead. Drop them on a free part of the bar for a *Send to* page: the apps Windows recommends for the type, any other app by typing its name, workflows for these files, *Show in folder*, *Open terminal here*, *Copy path*. The same page opens for files copied in File Explorer (*Send copied files…* in the Command Center) and for a file found there (Ctrl+O); an app's right-click menu has *Open copied files with this app*. Terminals and script programs take no files this way, because they would run them. A workflow can work on files: write `{files}`, `{file}` or `{folder}` in `open_with = Paint \| {files}`, `terminal = {folder}`, `folder`, `file` or `run`, and `files = .png .jpg` (or `folder`, `any`) to say which. `for = code.exe` also puts it into that app's right-click menu. The example *Open Project* opens a folder in File Explorer, Visual Studio Code and a terminal |
| Bar menu → *Activity timeline* | Off until you switch on *Record*. Then Lightbar notes which window was in front, when and for how long, and which workspace you restored, in one text file per day (`%APPDATA%\Lightbar\activity`) that never leaves the PC. *Open*, Win+Alt+Y or `history <text>` in the Command Center shows it by hour or by app (Ctrl+G) with a search over all kept days; Enter goes back to the window or starts the app again (not the document inside it). *Pause*, *Record window titles*, *Keep* (7 to 90 days, 14 by default), *Exclusions…* (`app = program.exe`, `title = word`) and *Clear history…* (asks first, deletes for good). Private browser windows, password managers and sign-in windows are always left out. No keystrokes, screenshots or clipboard. The files are not encrypted, and presentation mode hides the entries |
| Bar menu → *Contextual buttons* | A few extra buttons next to the notification area that fit the app in front: a terminal for developer apps, previous/play/next for media apps, the microphone for call apps. An open workspace adds its project folder (its first `folder` line), and the terminal opens there. Workflows join in with `for = code.exe` or `in_workspace = Coding`. They use only free space, never move other buttons and do nothing without a click. While you drag files, apps registered for the type are outlined. Turn all or single kinds off here or by right-clicking such a button; *Choose apps…* opens the lists (`context.txt`) |
| Win+Shift+T | Text Extractor: the screen freezes, drag a rectangle and the text in it is recognised with Windows' own OCR (`Windows.Media.Ocr`, languages of your Windows display/input settings) and copied to the clipboard. Esc or right-click cancels. Nothing runs while idle: the screenshot and selection window exist only while you select, and recognition runs on a short-lived thread that ends afterwards. Change or turn off with `text_extractor = …` in `shortcuts.txt` |
| Bar menu → *Window zones* | FancyZones-style zones: hold **Shift** while dragging a window and release it over a zone to snap it there (add **Ctrl** to span several zones). **Win+Alt+Left/Right** moves the active window to the previous/next zone (change in `shortcuts.txt`). Pick a layout in the menu (columns, rows, grids, priority grid 25/50/25, or your own zones); *Edit zones…* opens `%APPDATA%\Lightbar\zones.txt` (`layout`, `gap`, `zone = left, top, width, height` in %). Costs almost nothing at rest: one window-event hook, no timer, no cached settings; the zone overlay only exists while you drag with Shift |
| Win+Shift+V | Advanced Paste (like PowerToys): a small menu opens at the text cursor and pastes the clipboard converted: *1* plain text (no formatting), *2* Markdown (from copied web/Word HTML: headings, bold/italic, links, lists, tables, code, quotes), *3* JSON (valid JSON re-indented in its original order, CSV/TSV tables become a list of objects, `key: value` lines an object, other lines a list), *4–6* as a `.txt`, `.html` or `.png` file (put on the clipboard like a copied file, for file dialogs and folders; files live in `%TEMP%\Lightbar Paste` and are removed after a day). With the AI set up (`ai.txt`) the menu also lists your own AI actions from `%APPDATA%\Lightbar\paste.txt` (`Name = instruction`, *Edit AI actions…* in the menu; defaults: fix spelling, translate to English, summarize); the answer is pasted when it arrives. Win+Ctrl+Alt+V pastes as plain text right away. Nothing runs while idle: no window, thread or timer, the clipboard is only read when you press the shortcut. Change or turn off with `advanced_paste = …` / `paste_plain = …` in `shortcuts.txt` |
| Bar menu → *Customize shortcuts…* | opens `%APPDATA%\Lightbar\shortcuts.txt`: one line per action (`task_view = Win+Tab`, `snip = none`); every customizable shortcut is listed with its default, and an older file gets the shortcuts of newer features added (with their defaults, so nothing changes) when you open it; the fixed ones (Win, Win+1…0 and its Shift/Ctrl/Alt variants, Alt+Tab in shell mode) are listed at the end for reference; only Win combinations, applies the next time Win is pressed, errors go to the log |
| `lightbar.exe --install-shell` | opt-in: registers Lightbar as the shell for this user only (`HKCU\...\Winlogon\Shell`, no admin rights). From the next sign-in Windows starts Lightbar instead of Explorer, Lightbar runs the startup apps, and programs that start `explorer.exe` only get a folder window. Quitting Lightbar starts Explorer for the session and keeps the registration; if the watchdog gives up, the registration is removed and Explorer is the shell again. Undo: `lightbar.exe --uninstall-shell`. Emergency: Ctrl+Shift+Esc → Run new task → `reg delete "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /f` |
| `lightbar.exe --shell-test` | experimental: run Lightbar as the only shell for this session (Explorer is stopped, no registry change); exiting Lightbar starts Explorer again. Lightbar then also handles Win+E (File Explorer window), Win+R (Windows' own Run dialog, in a helper process that ends with it), Win+P (menu: PC screen only, duplicate, extend, second screen only), Win+K (connect to a wireless display), Win+I (Settings), Win+PrintScreen (whole screen to the clipboard and the Screenshots folder), Win+N (its notification list), Win+D, Win+Arrow (snap/maximise/minimise) and Win+Shift+S (its own screen snip: drag a rectangle, the picture goes to the clipboard and is saved to Windows' Screenshots folder (inside OneDrive when OneDrive backs up Pictures), and the on-screen note names the folder; the bar menu's *Snips* submenu shows where snips go and lets you choose another folder (`snip_folder=` in settings.txt, empty = Screenshots); after saving, the snip opens in Paint for markup (pen, highlighter, shapes, crop), or not at all, as chosen in the same submenu (`snip_editor=paint|none`). Snipping Tool can't be used for this without Explorer: started through its execution alias it ignores the file and opens empty, and `ms-screenclip:` needs Explorer's activation service; Esc or right-click cancels. The Snipping Tool app itself still opens from Start, but its "New" button cannot work without Explorer, because Windows starts its capture overlay through Explorer), plus its own Alt+Tab switcher (live previews with each app's icon, most recently used first) and its own Task View (Win+Tab, task view button) and its own virtual desktops (Win+Ctrl+D, Win+Ctrl+Left/Right, Win+Ctrl+F4, Win+Ctrl+Shift+Left/Right moves the active window; windows of other desktops are hidden and always shown again when Lightbar exits, restarts after a crash or gives up). The volume keys (including Fn+F2/F3 and similar) change the volume in 2 % steps with an on-screen level, brightness keys and touchpad gestures that arrive as HID keys (such as the edge swipes of ASUS Smart Gesture) change the built-in display in 5 % steps, also with an on-screen level, and shortcuts sent by touchpad gesture software are handled too. Balloon notifications of tray icons appear as Lightbar notifications (a click goes to the app, the X or a right-click closes the popup at once), and a notice appears when the battery reaches the low and critical levels of the Windows power plan. A welcome text in the middle of the black background shows that Lightbar is ready; its size follows the screen resolution, and the bar menu's "Customize welcome text…" opens `%APPDATA%\Lightbar\welcome.txt` in Notepad (first line large, the rest small, placeholders `{user}` `{date}` `{time}`, `seconds = N` hides it after N seconds, no text lines turns it off). Behind it Lightbar draws a **generative background** instead of plain black: a new composition at every sign-in or shell start, computed from a random seed with GDI (82 patterns in 20 categories – geometry, organic, digital, minimal, experimental, plus Catholic, Christian, Islamic, Buddhist & Zen, Indonesian, Japanese, Chinese, botanical, oceanic, topographic, celestial, Art Deco, Bauhaus, architectural and tessellation; the four religious categories appear only when chosen, not under "All" – and 10 palettes); no image files, no full-screen bitmap, nothing running afterwards unless the optional slow animation is on (it pauses on battery, when locked or when a maximised window covers the screen). Every display gets its own composition in the same palette. The bar menu's *Generative background* submenu switches it off, chooses random-every-start or persistent, generates a new one, locks the current one as a favourite, and sets category, palette, detail, animation, low-memory mode and reduced motion. Only seed and choice are saved, in `%APPDATA%\Lightbar\background.txt`; `lightbar.exe --bg-bench <folder>` measures time, memory and GDI objects of every pattern. If Explorer comes back on its own, Lightbar stops it again (at most 3 times in 10 minutes). Emergency: Ctrl+Shift+Esc → Run new task → `explorer.exe` |
| Bar menu → *Store apps and Settings* | shell mode only, on by default: Store apps and the Settings app need a Windows service that normally lives in Explorer. Lightbar starts Windows 11's own `ShellAppRuntime.exe`, which provides it without Explorer, and ends it before Explorer comes back. Switch it off here (or `store_apps=0` in settings.txt) to save its memory; Store apps then only start if they have an app execution alias, and Settings links open Control Panel (Bluetooth: Lightbar's own device list). Right after sign-in, while `ShellAppRuntime.exe` is still starting, a Settings page without a Control Panel counterpart opens as soon as it is ready. Startup apps are still run by Lightbar, once, and with this on also the enabled startup tasks of Store apps (such as Teams). Experimental |
| `lightbar.exe --search-test <term>` | run an index search, write the result to `%APPDATA%\Lightbar\search-test.txt` |

Settings (right-click the taskbar) are stored in `%APPDATA%\Lightbar\settings.txt`. A custom clock format can only be set there, e.g. `clock_format=HH:mm|ddd dd.MM.`: the picture syntax of Windows' `GetTimeFormatEx`/`GetDateFormatEx` (`H`/`HH` hours, `h` 12-hour, `mm` minutes, `ss` seconds, `tt` AM/PM, `d`/`dd` day, `ddd`/`dddd` weekday, `M`/`MM`/`MMM` month, `yy`/`yyyy` year, text in single quotes). The part after `|` is the second line (empty = one line; without `|` the date follows the menu choice); an empty value uses the regional format. The clock menu shows "Eigenes Format (settings.txt)" checked while one is set and opens the file. Edits are picked up the next time a taskbar menu opens, or within 30 seconds. Starts, exits, watchdog restarts and work-area corrections are logged to `%APPDATA%\Lightbar\lightbar.log` (no personal data). To quit Lightbar for good, use right-click → "Lightbar beenden" or `--uninstall`; killing the process makes the watchdog restart it.

## Notes

- **Antivirus / SmartScreen:** the executable is not code-signed and installs a low-level keyboard hook to take over the Windows key. Some antivirus products flag that pattern. The source is all here.
- **Usage display:** reads the local logins of Claude Code (`~/.claude/.credentials.json`) and Codex (`~/.codex/auth.json`) and calls their *undocumented* usage endpoints. Tokens are never stored, logged or sent anywhere else. These endpoints may change at any time, and using them may not be covered by the providers' terms – which is why the feature is off by default.
- **Proxy:** the usage requests use `HTTPS_PROXY` / `https_proxy` if set (respecting `NO_PROXY`; credentials in the URL like `http://user:pass@proxy:3128` are supported), otherwise the WinHTTP proxy (`netsh winhttp set proxy`), otherwise Windows' proxy settings (including PAC/WPAD).
- Explorer keeps running (desktop, file windows); only its taskbar is hidden.
- **Started from a packaged app** (e.g. the terminal of an MSIX app such as the Claude desktop app): Windows would redirect Lightbar's settings, log and registry writes into that app's private container. Lightbar detects this and relaunches itself outside the container. Writing the Run key from there still lands in the container, so in that case only the scheduled task provides autostart.

## Known limitations

- Multi-monitor support is new and only lightly tested on real multi-display hardware. If Explorer does not reserve a taskbar's space (reported on multi-monitor setups), Lightbar sets that display's work area itself
- Jump lists show recent/frequent items only (no app-defined tasks); notification centre and widgets are Windows' own
- Touch and pen work through Windows' mouse emulation (tap = click, press-and-hold = right-click); untested on real touch hardware
- German UI

## License

[MIT](LICENSE). Not affiliated with or endorsed by Microsoft. Windows is a trademark of Microsoft Corporation; the optional Windows-logo start button is off by default.
