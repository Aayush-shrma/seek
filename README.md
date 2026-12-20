# Seek

One search bar for everything: apps, every file and folder on your drives, the text inside images (OCR) and PDFs, plus math, web search, shell commands and system commands.
Press **Alt+Space**. Runs on Windows and Linux (Tauri: Rust backend + HTML UI).

## Install (Windows 10/11)

From PowerShell:

```powershell
irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/get.ps1 | iex
```

Or download **Seek-setup.exe** from the [latest release](https://github.com/Aayush-shrma/seek/releases/latest) and run it. Either way it installs for your user only (no admin), starts at login, and opens with Alt+Space. Running the command again updates Seek.

## Uninstall

```powershell
irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/uninstall.ps1 | iex
```

It removes Seek, then asks whether to delete your data too (search index, learned results, settings). You can also use the tray icon → *Uninstall Seek…*, or Settings → Apps.

## What you can type

| Type | Does |
|---|---|
| `chrome`, `vsc`, `report` | Apps (fuzzy, so `vsc` finds Visual Studio Code) and files/folders by name. Several words = all must match. |
| `/img invoice total` | Images whose **text inside** contains those words (OCR). Type a whole sentence: the exact phrase ranks first, and one misread word is forgiven. |
| `/pdf quarterly revenue` | PDFs whose **text inside** contains those words, ranked the same way |
| `2*(3+4)`, `sqrt(2)^2` | Calculator; Enter copies the result |
| `> ipconfig` | Runs a PowerShell command (PowerShell 7 if installed) |
| `g rust tauri` | Web search (also always the last result) |
| `github.com` | Opens the URL |
| `lock`, `sleep`, `restart`, `empty recycle bin` | System commands (dangerous ones ask for a second Enter) |
| `/` | Lists the prefix commands |

Seek learns from what you pick: if you type `power` and open PowerShell, then `power` (or `pow`) shows PowerShell above PowerPoint from then on.

## Keys and mouse

| Key | Action |
|---|---|
| Enter / click | Open |
| Ctrl+Enter / Ctrl+click | Open containing folder |
| Ctrl+Shift+Enter | Run as administrator (pkexec on Linux) |
| Shift+Enter / Shift+click / right-click / → | Actions menu: open, PowerShell here, open folder, add to Quick Access, copy path, copy name, run as admin, open with…, properties, move to Recycle Bin |
| Alt+1…9 | Pick the result (or action) with that number |
| Ctrl+C | Copy path of the selected result |
| ← / Esc | Leave the actions menu; Esc again clears, then hides |
| Tab on a `/` hint | Autocomplete the command |

## Settings

Tray icon → *Open settings file* (or type `seek settings`). Restart Seek after editing.

```json
{
  "hotkey": "Alt+Space",
  "content_dirs": ["C:\\Users\\you\\Desktop", "..."],
  "ocr_images": true,
  "index_pdfs": true,
  "web_search": "https://www.google.com/search?q=",
  "max_results": 40
}
```

`content_dirs` are the folders scanned for text inside images and PDFs (default: Desktop, Documents, Downloads, Pictures, OneDrive). The file-name index always covers every fixed drive.

**Alt+Space is taken by Flow Launcher / PowerToys Run.** Quit them (or change their hotkey) before starting Seek, or set another hotkey here.

## How it works

- **File names:** every fixed drive is walked once in parallel (about a minute the first time), then kept as one packed name buffer, cached to disk, and searched with a SIMD substring scan, so search is instant. A file watcher adds and removes files live; *Rebuild file index* in the tray does a full rescan.
- **Images:** Windows' built-in OCR engine (no download). Each image is read four ways (as is, grayscale, white text only, dark text only) and every word any pass finds is kept, so outlined meme captions and colored text are caught. Linux uses `tesseract`, so install it (`sudo apt install tesseract-ocr`).
- **PDFs:** text layer via `pdf-extract`, read in a child process with a 30 s timeout so a broken PDF can't stall indexing. Scanned PDFs with no text layer aren't covered yet.
- **Text search** (`/img`, `/pdf`): a SQLite FTS5 index with the trigram tokenizer, so any part of a word matches (`ghtwat` finds `brightwater.io`); terms under 3 letters fall back to `LIKE`. `/img` or `/pdf` alone lists the newest ones.
- **New files show up in seconds:** the content folders (plus Game Bar's `Videos\Captures`) are watched, so a new screenshot or downloaded PDF is read about 1.5 s after it's saved. Backlogs are read newest first, at background priority, with a full rescan every 30 minutes.

## Credits

The `/img` and `/pdf` search design — trigram full-text index, short-term fallback, watching screenshot folders and indexing newest first — follows [gyotaku](https://github.com/xevrion/gyotaku) by [xevrion](https://github.com/xevrion), a screenshot search tool. gyotaku is GPL-3.0; Seek reimplements the ideas and contains none of its code. Seek uses Windows' own OCR engine where gyotaku runs PaddleOCR models.

Data lives in `%APPDATA%\dev.seek.launcher` (Windows) or `~/.local/share/dev.seek.launcher` (Linux).

## Build

Windows (MSVC or MinGW toolchain):

```
cargo build --release
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

`install.ps1` copies the build to `%LOCALAPPDATA%\Programs\Seek`, starts it at login and turns off Flow Launcher's autostart (it reads the build folder from `cargo metadata`). Skip it to just run `target\release\seek.exe`.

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

On Wayland, global hotkeys can't be grabbed by apps: bind a key in your desktop's keyboard settings to run `seek`. A second launch toggles the bar.

Tests: `cargo test`

## License

[MIT](LICENSE). The `/img` and `/pdf` design credits [gyotaku](https://github.com/xevrion/gyotaku) (see Credits); no gyotaku code is included.
