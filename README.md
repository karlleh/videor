# Videor

Videor is a local-first Windows desktop video editor written in Rust. It provides video preview, independently positioned video and audio timeline clips with split/delete controls, playback-speed adjustment, and H.264, H.265, or AV1 MP4 compression.

## Requirements

- Rust stable (`rustup` / Cargo; setup steps below)
- FFmpeg and FFprobe available on `PATH`, or `ffmpeg.exe` and `ffprobe.exe` placed beside the Videor executable
- Audio preview uses the Windows default audio output device; editing remains available if no output device is available
- On Windows, the Rust MSVC build tools (Visual Studio Build Tools) are also required

The app does not use npm, Electron, a browser, or a remote service. FFmpeg and FFprobe are external tools.

## Install FFmpeg on Windows

FFprobe is included with FFmpeg. In PowerShell, install the FFmpeg package:

```powershell
winget install --id Gyan.FFmpeg.Shared --exact
```

When installation completes, **close and restart Videor** so it can pick up the updated `PATH`. In PowerShell, check that it can find both tools and show their locations:

```powershell
Get-Command ffmpeg, ffprobe | Select-Object Name, Source
ffprobe -version
```

If `Get-Command` reports that `ffmpeg` or `ffprobe` cannot be found, the FFmpeg install folder is not on `PATH`. Find the folder containing `ffmpeg.exe` and `ffprobe.exe`, then add that folder to your user `PATH` using **Windows Settings → System → About → Advanced system settings → Environment Variables → User variables → Path → Edit → New**. Open a new PowerShell and restart Videor. Alternatively, copy both executables beside `videor.exe` (when running with `cargo run`, beside `target\debug\videor.exe`).

## Install Rust on Windows

Rustup is installed for your Windows user by default. This is enough to make `cargo` available in every terminal and project for that account; an all-users shared Rust installation is usually unnecessary.

Open PowerShell and install Rustup if it is not already installed:

```powershell
winget install --id Rustlang.Rustup --exact
```

Close and reopen PowerShell (and fully restart VS Code if it was already open), then verify the tools:

```powershell
rustup --version
rustc --version
cargo --version
```

If PowerShell says the commands are not recognized, first check whether Rustup installed its executables:

```powershell
$cargoBin = Join-Path $HOME '.cargo\bin'
Test-Path (Join-Path $cargoBin 'cargo.exe')
```

If that returns `True`, add the folder to your user `PATH` permanently:

```powershell
$cargoBin = Join-Path $HOME '.cargo\bin'
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$entries = @($userPath -split ';' | Where-Object { $_ })
if (-not ($entries | Where-Object { $_.TrimEnd('\') -ieq $cargoBin.TrimEnd('\') })) {
    $newPath = if ($userPath) { "$userPath;$cargoBin" } else { $cargoBin }
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
}
```

Open a **new** PowerShell window after changing `PATH`. To use Cargo immediately in the current window without restarting it:

```powershell
$env:Path = "$(Join-Path $HOME '.cargo\bin');$env:Path"
cargo --version
```

If `Test-Path` returns `False`, run the `winget install` command above and reopen PowerShell. Rust is installed per user; installing it for every Windows account is a separate, administrator-level setup and is not needed to build Videor.

Rust alone is not enough to link a Windows executable. Rustup's default Windows target is MSVC, which needs Microsoft's linker (`link.exe`) and Windows SDK; `link.exe` is included with Visual Studio Build Tools, not a separate Rust download.

Install **Visual Studio Build Tools 2022** and select the **Desktop development with C++** workload. Make sure the MSVC x64/x86 build tools and a Windows 10 or 11 SDK are selected. After installation, open **Developer PowerShell for VS 2022** or **x64 Native Tools Command Prompt for VS 2022**, then run:

```powershell
Get-Command link.exe | Select-Object Name, Source
cargo run
```

For VS Code, launch it from that Developer PowerShell (`code .`) so its integrated terminal and build tasks inherit the Visual Studio linker environment. A normal PowerShell can still report `link.exe not found` even after Build Tools are installed, because it may not have the Visual Studio environment set up. The previous build error in this workspace was this missing-linker issue.

## Run from source

```powershell
cargo run
```

## Build a Windows executable

```powershell
cargo build --release
```

The executable is created at `target\release\videor.exe`. For a portable folder, copy `videor.exe` and the matching `ffmpeg.exe` and `ffprobe.exe` into the same folder. Alternatively, keep FFmpeg on `PATH`.

The app's top bar displays its Cargo package version and build number. The build number defaults to the current Git commit count; set `VIDEOR_BUILD_NUMBER` before building to supply a CI or release build number. Increase the package version in `Cargo.toml` when publishing a new version.

The bundled Lucide SVG icons are in `assets/lucide`; their upstream licenses are included in [assets/lucide/LICENSE](assets/lucide/LICENSE).

During playback, the preview plays audio from each video clip and added audio clips in sync with the timeline. Use **Mute video audio** and **Mute added audio** independently; these settings apply to both preview and export. **Open video** loads the first source; **Add video** appends another source clip to the end of the timeline. **Add audio** imports audio at the playhead. Video and audio clips appear on separate timeline tracks; drag clips to reposition them, select a clip and drag its edges to trim, and click the ruler or tracks to seek. Select a clip and seek inside it to split; delete selected clips as needed. Use the timeline zoom controls to inspect detail and **Fit** to show the full timeline again. **Undo (Ctrl+Z)** restores the most recent split, trim, or delete, up to 100 edits. Empty video regions export as black, and audio clips are mixed at their timeline positions with any unmuted audio embedded in each video source. Choose **Export audio · MP3** to render just the unmuted timeline audio sources as a 192 kb/s MP3, respecting clip positions, trimming, playback speed, and mute controls; no video is included. **Export video · MP4** applies the playback speed and CRF quality preset. Enable **Auto open exported file location** to reveal the completed export in its file manager. **Hide preview** pauses video-frame extraction without stopping audio playback; this can improve editor responsiveness and reduce resource contention during export, but does not directly make FFmpeg's encoding faster.

Export performance

- H.264 supports automatic selection of tested NVIDIA NVENC, AMD AMF, and Intel QSV encoders, with software H.264 as a fallback.
- H.265 and AV1 use NVIDIA NVENC when the installed FFmpeg and GPU can encode that codec; otherwise they use `libx265`, `libsvtav1`, or `libaom-av1` when available. Videor probes each codec/encoder combination and disables unavailable options. Automatic selects a tested hardware encoder when available.
- The quality presets use codec-specific quality values and encoder presets. AV1 software encoding is generally the slowest option.
- An untouched, 1× H.264 export reuses the source streams without transcoding. Choosing H.265 or AV1, adding audio, positioning or splitting clips, changing speed, or creating gaps requires re-encoding.

If NVIDIA NVENC is missing from the encoder options, verify both the FFmpeg build and driver:

```powershell
ffmpeg -hide_banner -encoders | findstr /i "nvenc"
ffmpeg -hide_banner -f lavfi -i "color=c=black:size=256x256:duration=0.1:rate=1" -frames:v 1 -c:v h264_nvenc -f null -
```

The first command should list `h264_nvenc`. The second should complete without an encoder or CUDA initialization error. If the encoder is listed but the test fails, update or repair the NVIDIA display driver and restart Windows. Videor detects encoders when it starts, so restart it after changing FFmpeg or the GPU driver.

In VS Code, use **Run Videor** to launch from source or **Build Videor Windows executable** to create the release executable.

## License

Videor is dual-licensed under either the [MIT License](LICENSE-MIT) or the
[Apache License, Version 2.0](LICENSE-APACHE), at your option. This applies to
Videor's code; FFmpeg and other dependencies remain under their respective
licenses. See the license files for the terms.
