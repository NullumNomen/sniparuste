<div align="center">

<img src="assets/app.svg" width="128" alt="Sniparuste icon">

# Sniparuste

**Snip it. Pin it. Keep working.**

A tiny, fast screenshot and pin tool for Windows, written in Rust<br>
and tuned to stay smooth on 4K displays, weak CPUs and remote desktops.

![Platform](https://img.shields.io/badge/platform-Windows%2010%2B%20x64-1D2F4F)
![Rust](https://img.shields.io/badge/Rust-Win32%20%2B%20GDI-E4672B)
![Size](https://img.shields.io/badge/exe-under%201%20MB-EDB24A)

<img src="assets/screenshot.png" width="860" alt="Selecting an area and annotating it">

</div>

## Why

Many screenshot tools lean on a GPU-accelerated UI framework. Over RDP, or on a small
server, that often means software rendering, and every mouse move gets expensive.
Sniparuste talks to Win32 and GDI directly and repaints only the pixels that changed.

| Measured on an Intel N97, 3840 × 2160 | Time |
| :-- | --: |
| One step of dragging a selection | about 0.9 ms |
| One step of a 2,000-point pen stroke | under 1 ms |
| Finding every box in the picture, in the background | about 10 ms |
| Pinning a full 4K screenshot | about 25–60 ms |

<sub>Figures come from the built-in <code>--selftest</code>. They exclude the time a remote desktop needs to send the picture.</sub>

Memory, counted honestly. *Private* is what Sniparuste itself allocates. *Working set* is what
Task Manager's Details tab can show, and includes memory that Windows maps into the process.

| Measured on a 2732 × 2048 screen, where one full frame is 21 MB | Private | Working set |
| :-- | --: | --: |
| Idle after start | 2 MB | 9 MB |
| Taking a screenshot | 26 MB | 65 MB |
| Drawing on an 800 × 600 selection | 29 MB | 68 MB |
| After a screenshot, nothing pinned | 4 MB | 43 MB |

<sub>While snipping, private memory is one frame plus small change. Most of the rest is Windows: about 21 MB for reading the screen, which it keeps afterwards, and about 17 MB of shared font cache. Annotating a larger selection needs up to one more frame.</sub>

## Features

- 📐 **Snip** – drag an area, then resize, move or nudge it by the pixel.
- 🧲 **Snap** – windows, panels, buttons and anything else that looks like a box light up under the cursor. Click to take one, scroll for a larger or smaller one.
- ⚡ **Super key** – hold <kbd>Win</kbd> and drag to pin an area at once, or click to pin a whole window. <kbd>Alt</kbd> and <kbd>Ctrl</kbd> work too, or turn it off.
- 📌 **Pin** – float any snip above other windows. Zoom, fade, rotate, flip, invert.
- ✏️ **Annotate** – shapes, arrows, pen, mosaic, smudge, text and numbered markers, with undo and redo.
- 🎨 **Pick colors** – a magnifier shows the pixel under the cursor; press <kbd>C</kbd> to copy its hex code.
- ↩️ **Restore** – pins return after a restart, right where they were. Closed one by mistake? Bring it back from the tray menu.
- 🧩 **Plugins** – add text recognition only if you want it. See [Plugins](#plugins).
- 🌐 **Two languages** – English and Simplified Chinese. Follows Windows, or choose one in Settings.
- 🚀 **Start with Windows** – optional, one check box in Settings.
- 📦 **Portable** – one file, no installer, no runtime to install.

## Install

1. Download the latest zip from the **Releases** page and unpack it.
2. Run `sniparuste.exe`. It lives in the system tray.

The executable is not code-signed, so SmartScreen may warn you on first launch.
Each release includes a SHA-256 checksum for verification.

## Shortcuts

All global hotkeys can be changed in **Settings** (**设置** in Chinese) from the tray menu. Function keys, `PgUp`, `PgDn`, `Home`, `End`, `Insert`, `Pause` and `PrtSc` also work on their own, without Ctrl or Alt. Settings tells you when two of them clash or another program uses one; <kbd>Backspace</kbd> clears a hotkey you don't need.

| Global | |
| :-- | :-- |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>A</kbd> | Take a screenshot |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>S</kbd> | Snip, pin and copy at once: select an area or click a window |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>V</kbd> | Pin the image or text on the clipboard. Press again to bring back closed pins, the last one first (up to 10) |
| Hold <kbd>Win</kbd> and drag | Pin and copy the area (<kbd>Esc</kbd> cancels) |
| Hold <kbd>Win</kbd> and click | Pin and copy the window under the cursor |

<details open>
<summary><b>While snipping</b></summary>

| Key | Action |
| :-- | :-- |
| <kbd>T</kbd> | Pin |
| <kbd>Enter</kbd> or double-click | Copy |
| <kbd>S</kbd> | Save as PNG |
| <kbd>1</kbd> – <kbd>6</kbd> | Shape, arrow, pen, mosaic, text, number |
| Click | Take the highlighted area |
| Mouse wheel | Before selecting: highlight a larger or smaller area. With a tool: change its size |
| <kbd>Ctrl</kbd> + <kbd>Z</kbd> / <kbd>Ctrl</kbd> + <kbd>Y</kbd> | Undo / redo |
| Arrow keys | Move the selection by one pixel |
| <kbd>Shift</kbd> + arrow keys | Resize the selection by one pixel |
| <kbd>Ctrl</kbd> + <kbd>A</kbd> | Select the whole monitor |
| <kbd>Esc</kbd> or right-click | Step back, then cancel |

</details>

<details>
<summary><b>On a pinned image</b></summary>

| Input | Action |
| :-- | :-- |
| Drag | Move |
| Mouse wheel | Zoom |
| <kbd>Ctrl</kbd> + mouse wheel | Change opacity |
| <kbd>1</kbd> | Original size |
| <kbd>Ctrl</kbd> + <kbd>C</kbd> / <kbd>Ctrl</kbd> + <kbd>S</kbd> | Copy / save |
| <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd> | Save as… |
| <kbd>Space</kbd> | Annotate: opens the toolbar, press again when done (<kbd>Esc</kbd> discards). Other windows stay usable meanwhile |
| Double-click or <kbd>Esc</kbd> | Close (can be restored) |
| <kbd>Shift</kbd> + <kbd>Esc</kbd> | Close for good |
| Right-click | Menu |

</details>

> [!TIP]
> To hide passwords or ID numbers, use the largest mosaic size or cover them with a solid
> shape. Text under fine mosaic can sometimes be reconstructed. Smudge has a soft rim that
> lets a little of the picture through, so brush well past the edges of what you want to hide.

## Running as administrator

Windows hides input meant for elevated windows, such as Task Manager, from normal programs.
If the super key should work over them too, turn on **Run as administrator** in Settings.
It is off by default. Put the program in `C:\Program Files\Sniparuste` first, so that other
programs cannot replace it. Together with **Start with Windows** it uses a scheduled task,
which avoids a prompt at every sign-in.

## Plugins

A plugin gets the selected picture and returns text, which goes to the clipboard. It adds a
button to the snipping toolbar and an entry to the menu of pins.

| Plugin | What it does |
| :-- | :-- |
| [ocr-windows](https://github.com/NullumNomen/sniparuste-plugins/tree/main/ocr-windows) | Text recognition with the engine built into Windows. Nothing leaves your computer. |

More may follow in [sniparuste-plugins](https://github.com/NullumNomen/sniparuste-plugins).

Unpack a plugin next to `sniparuste.exe`, so that you get `plugins\<name>\plugin.toml`, and
restart Sniparuste. Turn plugins on and off, or remove them, under **Settings › Manage plugins**.

<details>
<summary><b>Writing your own</b></summary>

Put a folder with your program and this `plugin.toml` into `plugins`:

```toml
api = 1
name = "My plugin"
name_zh = "我的插件"   # optional
run = "my-plugin.exe"  # .exe, .cmd or .bat in the same folder
category = "ocr"       # ocr, translate, upload or other; optional
os = "windows"         # windows, macos, or "windows, macos"; optional
timeout = 30           # seconds, optional
```

The list of plugins shows both. A plugin made only for another system is shown
there but cannot be turned on.

The program reads a PNG from standard input and writes UTF-8 text to standard output. Exit
code 0 copies the text; after any other code it is shown as an error. Up to eight plugins are loaded.

Plugins are ordinary programs, so install only those you trust. They get no administrator
rights, even if Sniparuste runs as administrator.

</details>

## Build from source

You need [Rust](https://rustup.rs) and the Visual Studio Build Tools with the C++ workload.

```powershell
cargo test
cargo build --release
```

The result is `target\release\sniparuste.exe`.

## Files

| What | Where |
| :-- | :-- |
| Log | `%LOCALAPPDATA%\Sniparuste\sniparuste.log` |
| Screenshots | `Pictures\Sniparuste`, unless changed in Settings |
| Pins on screen | `%LOCALAPPDATA%\Sniparuste\pins`, unencrypted; deleted when you close the pin or turn restoring off |

Sniparuste makes no network connections. For the super key it watches only for the chosen modifier
and <kbd>Esc</kbd>, and follows the mouse only while that modifier is held. Nothing is recorded.

## License

[MIT](LICENSE)

## Roadmap

- macOS: developed separately in [sniparuste-macos](https://github.com/NullumNomen/sniparuste-macos)
- [x] English user interface

---

<sub>Sniparuste is an independent project with its own code and artwork. It is not affiliated with or endorsed by Snipaste.</sub>
