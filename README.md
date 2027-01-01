<img alt="ToysRust: The PowerToys utilities, rewritten in Rust to use a fraction of the memory." src="docs/readme/cover.webp" width="100%">

<p align="center">
  <b>The PowerToys utilities, rewritten in Rust to use a fraction of the memory.</b><br>
  42 utilities, the same settings files and the same shortcuts, in one small process.<br>
  Close PowerToys, open ToysRust, and carry on where you were.
</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>3.6 MB</h3>of memory with 15 utilities on<br><sub>PowerToys: 255 MB</sub></td>
    <td align="center" width="25%"><h3>1</h3>process in the background<br><sub>PowerToys: 4 when measured</sub></td>
    <td align="center" width="25%"><h3>9 MB</h3>on disk<br><sub>PowerToys: 1,062 MB</sub></td>
    <td align="center" width="25%"><h3>42</h3>utilities<br><sub>in 16 languages</sub></td>
  </tr>
</table>

<table align="center">
  <tr>
    <td align="center" width="33%"><a href="docs/readme/tour.webp"><img alt="A tour of Settings" src="docs/readme/tour.webp" width="100%"></a><br><sub>A tour of Settings</sub></td>
    <td align="center" width="33%"><a href="docs/readme/launcher.webp"><img alt="Command Palette, as you type" src="docs/readme/launcher.webp" width="100%"></a><br><sub>Command Palette, as you type</sub></td>
    <td align="center" width="33%"><a href="docs/readme/welcome.webp"><img alt="The welcome guide" src="docs/readme/welcome.webp" width="100%"></a><br><sub>The welcome guide</sub></td>
  </tr>
</table>

> [!WARNING]
> **Windows may warn you when you open it.** SmartScreen can show "Windows protected your PC" for new programs. Choose **More info › Run anyway** if you downloaded it from this page.

> [!IMPORTANT]
> **Download ToysRust only from this repository's Releases.** GitHub shows the SHA-256 of each file next to it. Every release is scanned on VirusTotal: the reports are at the end of its notes. The installed copy updates from there too.

<table>
  <tr>
    <td width="33%" valign="top"><b>Light</b><br>A utility that is off does not exist: no memory, no hooks, no windows. Each window gives back everything it used when you close it.</td>
    <td width="33%" valign="top"><b>A drop-in replacement</b><br>It reads and writes the same settings as PowerToys. Your zones, shortcuts and remapped keys are there from the first minute, and still there if you go back.</td>
    <td width="33%" valign="top"><b>Free and private</b><br>No account, no ads, no telemetry. The installed copy asks GitHub once a day for a new version. MIT licensed.</td>
  </tr>
</table>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/home-dark.webp">
  <img alt="The settings window. It follows the light or dark theme of Windows." src="docs/readme/home-light.webp" width="100%">
</picture>

<sub>The settings window. It follows the light or dark theme of Windows.</sub>

## How light

<img alt="Memory at rest: ToysRust with everything 3.6 MB; PowerToys Awake 14.1 MB, Always On Top 18.4 MB, main program 92.4 MB, Color Picker 130.2 MB" src="docs/readme/compare-memory.webp" width="100%">

ToysRust uses **3.6 MB of private memory with 15 utilities on**. In PowerToys, Color Picker, Always On Top and Awake alone take 162.7 MB, each in a process of its own, and the main program 92.4 MB more. In processor time there is no real difference: both programs are practically at zero when idle.

<img alt="Size on disk: ToysRust 9 MB, PowerToys 1,062 MB" src="docs/readme/compare-disk.webp" width="100%">

<details>
<summary><b>Every measurement, and how it was taken</b></summary>

PC: AMD Ryzen 5 7600X, 32 GB of memory, Windows 11 Pro. December 2026.

| Process | Private memory | Threads |
|---|---:|---:|
| **ToysRust 0.3.1**, 15 utilities on | **3.6 MB** | **5** |
| PowerToys 0.103, main program | 92.4 MB | 49 |
| PowerToys.AlwaysOnTop | 18.4 MB | 3 |
| PowerToys.Awake | 14.1 MB | 14 |
| PowerToys.ColorPickerUI | 130.2 MB | 42 |

- ToysRust: the installed copy in daily use, idle for 60 s: 0 ms of processor time. Its working set, which counts memory shared with other programs, was 28.9 MB. With Settings open, that window took another 56.3 MB, until it was closed.
- PowerToys: idle for 50 s, the day before, on the same PC. Each process used less than 20 ms of processor time.
- It is not an exact comparison: the two programs did not have the same utilities on, and PowerToys' main program serves several of them.
- Disk: the PowerToys folder on that PC had 2,929 files.

</details>

## ToysRust and PowerToys, side by side

|  | ToysRust | PowerToys |
|---|---|---|
| Memory at rest | **3.6 MB** | 255 MB |
| Background processes | **1** | Several, depending on what is on |
| Size on disk | **9 MB** | 1,062 MB |
| Settings files | The same | The same |
| Glass and acrylic windows | **Yes, adjustable** | No |
| Telemetry | **None** | Optional |
| New utilities of its own | **5** | — |

## What it does

**Only in ToysRust** — five utilities PowerToys does not have: actions in the corners of the screen, a shortcut that mutes every microphone, another that changes the speakers, a border around the window you are using and your shortcuts in large letters.

<sub>Hot Corners · Mute Microphone · Audio Switch · Active Window · Keys On Screen</sub>

**Windows** — snap them into zones, keep one on top, crop them, or open a whole desk at once.

<sub>Always On Top · Active Window · FancyZones · Workspaces · Window Hopper · Grab And Move · Crop And Lock</sub>

**Tools** — find and launch anything, pick a color, copy text from the screen, measure, zoom and record.

<sub>Command Palette · PowerToys Run · Color Picker · Text Extractor · Screen Ruler · ZoomIt · Shortcut Guide · Awake · Light Switch · Power Display · Mute Microphone · Audio Switch</sub>

**Keyboard and mouse** — remap keys, type accents, find the pointer, or control several PCs with one mouse.

<sub>Keyboard Manager · Quick Accent · Keys On Screen · Advanced Paste · Mouse Without Borders · Find My Mouse · Mouse Highlighter · Mouse Pointer Crosshairs · Cursor Wrap · Mouse Button Lock · Auto Hide Cursor · Mouse Jump · Hot Corners</sub>

**Files** — preview with a key, rename or resize in bulk, and see who has a file open.

<sub>Peek · PowerRename · Image Resizer · File Locksmith · New+ · File Explorer add-ons</sub>

**System** — editors for what Windows hides away.

<sub>Hosts File Editor · Environment Variables · Registry Preview · Command Not Found</sub>

<table>
  <tr>
    <td width="50%" valign="top"><img alt="FancyZones: layouts and the zone editor" src="docs/readme/zones.webp" width="100%"><br><sub>FancyZones: layouts and the zone editor</sub></td>
    <td width="50%" valign="top"><img alt="Color Picker: history, adjustments and formats" src="docs/readme/colors.webp" width="100%"><br><sub>Color Picker: history, adjustments and formats</sub></td>
  </tr>
  <tr>
    <td width="50%" valign="top"><img alt="PowerRename and Peek" src="docs/readme/files.webp" width="100%"><br><sub>PowerRename and Peek</sub></td>
    <td width="50%" valign="top"><img alt="Workspaces and Power Display" src="docs/readme/displays.webp" width="100%"><br><sub>Workspaces and Power Display</sub></td>
  </tr>
</table>

## Install

[View all releases](../../releases)

| Platform | Download | Run |
|----------|----------|-----|
| **Windows x64** | [toysRust-x64.7z](../../releases) | Run installer → launch ToysRust |
| **Windows ARM64** | [toysRust-arm64.exe](../../releases) | Run installer → launch ToysRust |
| **Linux x64** | [toysRust-Linux-x64.run](../../releases) | `chmod +x` → run installer |

1. Close PowerToys from its tray icon, if you have it. The two do not run together.
2. Open the file. To keep it, choose **Install on this computer** in Settings › Updates.

<details>
<summary><b>Updates, silent install and uninstall</b></summary>

- It installs for your user only, without administrator rights, in `%LOCALAPPDATA%\Programs\ToysRust`, with a Start menu shortcut.
- The installed copy looks for a new version once a day and asks before installing it.
- To carry it on a USB drive, do not install it: turn on **Portable mode** in Settings › Backup and restore, and the settings go in a folder beside the program.
- From a terminal: `toysrust.exe --install`, or `toysrust.exe --install --quiet` for no questions.
- To remove it, use Windows' "Installed apps" or `toysrust.exe --uninstall`. Your settings are kept.
- It needs 64-bit Windows 11. It has not been tested on Windows 10.

</details>

## First steps

ToysRust lives in the notification area. A click on its icon opens Quick Access, with your utilities and their switches; Settings is one click further. The welcome guide explains each utility. The first time, Bricky, the brick of the logo, shows you around.

The language, English at first, is changed in Settings. So are the material of the windows (Mica, acrylic or glass), the accent color and the animations.

## Status

All 42 utilities are there, with more than 400 automated tests, some of them against answers recorded from PowerToys itself.

## Code signing policy

Free code signing provided by SignPath.io, certificate by SignPath Foundation.

- **Committers and reviewers:** iagoesteevezz
- **Approvers:** iagoesteevezz

Every release is built from this repository by GitHub Actions, from a tagged commit of the main branch, with a build provenance attestation, and scanned on VirusTotal before it is offered.

**Privacy.** ToysRust sends no telemetry and collects no personal data. It connects to other systems only to check this repository's releases for updates (Settings › Updates), and when you ask it to: Mouse Without Borders with the computers you connect, a web search from PowerToys Run or Command Palette, the AI service you choose in Advanced Paste (off at first), or .NET, downloaded from Microsoft the first time you add a community plugin to PowerToys Run.

## License

MIT. Parts are ported from PowerToys, © Microsoft Corporation, also MIT. ToysRust is an independent project, not affiliated with Microsoft.
