# Seek

One search bar for everything: apps, every file and folder on your drives, the text inside images (OCR) and PDFs, plus math, web search, shell commands and system commands.
Press **Alt+Space**. Made for Windows; Linux is experimental and is [built on your PC](#install-linux) (Tauri: Rust backend + HTML UI).

<p align="center">
  <img src="docs/demo-1080p.webp" alt="Seek over a colourful wallpaper: typing finds Spotify, Discord and Paint, /img ramen finds photos with that word in them, and /pdf powerhouse finds the page of a PDF that says it" width="100%">
</p>

## Install (Windows 10/11)

From PowerShell:

```powershell
irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/install.ps1 | iex
```

Or download **Seek-setup.exe** from the [latest release](https://github.com/Aayush-shrma/seek/releases/latest) and run it. Either way it installs for your user only (no admin), starts at login, and opens with Alt+Space. Running the command again updates Seek.

## Install (Linux)

Ubuntu or Debian:

```sh
curl -fsSL https://raw.githubusercontent.com/Aayush-shrma/seek/main/install.sh | bash
```

It installs the packages Seek needs (asks for sudo), and Rust if you don't have it, builds Seek and adds it to your app menu. The first build takes a few minutes. Run it again to update. On other distributions, install the packages yourself first; the script says which.

On Wayland, and on desktops that already use Alt+Space, make a shortcut for `~/.local/bin/seek --toggle` in the desktop's keyboard settings. Without `tesseract`, everything but `/img` works. Local disks are scanned; network shares, and Windows drives in WSL, are not. Changes in your home folder show up live, the rest at the next start or *Rebuild file index*.

## Uninstall (Windows 10/11)

From PowerShell:

```powershell
irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/uninstall.ps1 | iex
```

It removes Seek, then asks whether to delete your data too (search index, learned results, settings). You can also use the tray icon → *Uninstall Seek…*, or Settings → Apps.

## Uninstall (Linux)

```sh
curl -fsSL https://raw.githubusercontent.com/Aayush-shrma/seek/main/install.sh | bash -s -- --uninstall
```

It removes Seek and keeps your data. To delete that too, and the source it was built from:

```sh
rm -rf ~/.config/dev.seek.launcher ~/.local/share/dev.seek.launcher ~/.cache/seek-build
```

## What you can type

| Type | Does |
|---|---|
| `chrome`, `vsc`, `report` | Apps (fuzzy, so `vsc` finds Visual Studio Code) and files/folders by name. Several words = all must match. |
| `/img invoice total` | COntent like letters words inside images now searchable instantly |
| `/pdf quarterly revenue` | PDFs whose **text inside** contains those words, ranked the same way |
| `/clip` | Clipboard history: text you copied lately. Enter pastes it into the app you came from. Kept in memory only |
| `/emoji fire` | Finds an emoji and pastes it |
| `/wifi` | Wi-Fi networks: connect, disconnect, forget, or copy a saved password (Windows) |
| `yt cats`, `gh tauri` | Quicklinks: search a site straight away. Add your own in Settings, or text snippets to paste |
| `2*(3+4)`, `sqrt(2)^2`, `20% of 50` | Calculator; Enter copies the result |
| `10 km in miles`, `72f to c`, `1.5 gb in mb` | Unit conversion |
| `> ipconfig` | Runs a PowerShell command (PowerShell 7 if installed) |
| `g rust tauri` | Web search (also always the last result) |
| `github.com` | Opens the URL |
| `lock`, `sleep`, `restart`, `empty recycle bin` | System commands (dangerous ones ask for a second Enter) |
| `/` | Lists the prefix commands |

Before you type anything, Seek shows what you pinned and what you use most. It starts empty and fills up as it learns your habits.

Seek learns from what you pick: if you type `power` and open PowerShell, then `power` (or `pow`) shows PowerShell above PowerPoint from then on.

## Keys and mouse

| Key | Action |
|---|---|
| Enter / click | Open |
| Ctrl+Enter / Ctrl+click | Open containing folder |
| Ctrl+Shift+Enter | Run as administrator (pkexec on Linux) |
| Ctrl+K / Shift+Enter / Shift+click / right-click / → | Actions menu: open, pin, PowerShell here, open folder, add to Quick Access, copy path, copy name, run as admin, open with…, properties, uninstall, move to Recycle Bin, delete permanently |
| Alt+1…9 | Pick the result (or action) with that number |
| Ctrl+P | Pin or unpin the selected result |
| Delete / Shift+Delete | Move the selected file to the Recycle Bin / delete it for good (asks first) |
| Ctrl+C | Copy path of the selected result |
| Drag a result out | Drops the file (a copy, the original stays) or text into another app |
| Drop a file on the bar | Shows what you can do with it |
| ← / Esc | Leave the actions menu; Esc again clears, then hides |
| Tab on a `/` hint | Autocomplete the command |

## Settings

Open Seek from its own search results (type `seek` or `settings`), from the Start Menu, or from the tray icon → *Settings…*. Changes apply right away:

<p align="center">
  <img src="docs/settings.png" alt="Seek's Settings window: shortcut, language, web search, suggestions and clipboard history" width="600">
</p>

- **Shortcut:** click the keys and press a new combination. If another app already owns it, Seek says so and keeps the old one.
- **Language:** English or Español, or whichever Windows uses.
- **Folders to watch** for `/img` and `/pdf`: add or remove folders; removing one drops its text from the index. Game Bar's `Videos\Captures` is always included. Switch image or PDF reading off entirely.
- **Quicklinks:** your own keywords, for websites (`{query}` is what you type after the keyword) and for text to paste.
- **Performance:** Low (just the essentials, switch on what you want), Normal, or High (everything, always ready in memory), and a switch for every feature.
- **Suggestions** and **clipboard history** can be switched off; switching the history off also clears it. What password managers mark as private is never recorded.
- **Start with Windows**, **web search engine** (Google, DuckDuckGo, Bing, Brave, Perplexity, ChatGPT), number of results.
- **Appearance:** 11 themes (or follow Windows' light/dark), any accent colour, corner shape, bar size and position, animations on/off, with a live preview.
- **Updates:** check now, check automatically (at launch and hourly), and install by itself while Seek isn't in use (on by default for new installs). The tray menu offers an update when one is found.
- **Index and data:** rebuild the file index, forget learned results, open the settings file (`config.json`).

**Alt+Space is taken by Flow Launcher / PowerToys Run.** Quit them (or change their hotkey) before starting Seek, or pick another shortcut in Settings.

## Translations

Seek speaks English and Spanish. Corrections and new languages are welcome as a pull request:

1. Copy `ui/lang/es.json` to `ui/lang/<code>.json` (`fr.json`, `de.json`…) and translate the right-hand side. Leave the English on the left, `{0}`, `<b>` and commands like `/img` as they are.
2. Add the language to `LANGS` in `src/lang.rs`.
3. Run `node tests/lang.js`, which finds mistakes.

Anything not translated shows in English.

## How it works

- **File names:** every fixed drive is walked once in parallel (about a minute the first time), then kept as one packed name buffer in a cache file that Windows maps into memory as needed, and searched with a SIMD substring scan, so search is instant. A file watcher adds and removes files live; *Rebuild file index* in the tray does a full rescan.
- **Images:** Windows' built-in OCR engine (no download). Each image is read four ways (as is, grayscale, white text only, dark text only) and every word any pass finds is kept, so outlined meme captions and colored text are caught. Linux uses `tesseract`, so install it (`sudo apt install tesseract-ocr`).
- **PDFs:** text layer via `pdf-extract`, read in a child process with a 30 s timeout so a broken PDF can't stall indexing. Scanned PDFs with no text layer aren't covered yet.
- **Text search** (`/img`, `/pdf`): a SQLite FTS5 index with the trigram tokenizer, so any part of a word matches (`ghtwat` finds `brightwater.io`); terms under 3 letters fall back to `LIKE`. `/img` or `/pdf` alone lists the newest ones.
- **New files show up in seconds:** the content folders (plus Game Bar's `Videos\Captures`) are watched, so a new screenshot or downloaded PDF is read about 1.5 s after it's saved. Backlogs are read newest first, at background priority, with a full rescan every 30 minutes.

## Credits

The `/img` and `/pdf` search design — trigram full-text index, short-term fallback, watching screenshot folders and indexing newest first — follows [gyotaku](https://github.com/xevrion/gyotaku) by [xevrion](https://github.com/xevrion), a screenshot search tool. gyotaku is GPL-3.0; Seek reimplements the ideas and contains none of its code. Seek uses Windows' own OCR engine where gyotaku runs PaddleOCR models.

The glass behind the bar and the springs that move it are adapted from the MIT-licensed `compose` and `motion` crates of [Smooth](https://github.com/fursonek/smooth); see [THIRD-PARTY.md](THIRD-PARTY.md).

Data lives in `%APPDATA%\dev.seek.launcher` (Windows) or `~/.local/share/dev.seek.launcher` (Linux).

## Build

Windows (MSVC or MinGW toolchain):

```
cargo build --release
powershell -ExecutionPolicy Bypass -File .\install-dev.ps1
```

`install-dev.ps1` copies the build to `%LOCALAPPDATA%\Programs\Seek`, starts it at login and turns off Flow Launcher's autostart (it reads the build folder from `cargo metadata`). Skip it to just run `target\release\seek.exe`.

With the MinGW toolchain, the project path must not contain spaces (MinGW's dlltool breaks on them). If it does, point the build elsewhere with a local, untracked `.cargo/config.toml`:

```toml
[build]
target-dir = "C:/Users/<you>/.cache/seek-target"
```

Linux (Debian/Ubuntu):

```
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev build-essential tesseract-ocr
cargo build --release
```

Tests: `cargo test`, `node tests/lang.js` and `node tests/motion.js`

## License

[MIT](LICENSE). The `/img` and `/pdf` design credits [gyotaku](https://github.com/xevrion/gyotaku) (see Credits); no gyotaku code is included.
