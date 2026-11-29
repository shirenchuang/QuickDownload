# QuickDownload bundled tools

The executables are independent command-line programs. Their pinned archives, SHA-256 digests and download URLs are recorded in the adjacent tool-versions.json.

| Program | License and corresponding upstream records |
| --- | --- |
| yt-dlp 2026.11.23 | The project source uses the Unlicense. The PyInstaller release binaries use GPLv3+ and bundle additional code. [Release and source tarball](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.11.23) · [Source and workflows](https://github.com/yt-dlp/yt-dlp/tree/2026.11.23) · [License details](https://github.com/yt-dlp/yt-dlp/blob/2026.11.23/README.md#licensing) |
| Deno 2.9.8 | MIT for Deno itself, with separately licensed bundled dependencies including V8. [Release](https://github.com/denoland/deno/releases/tag/v2.9.8) · [Source and dependency lock](https://github.com/denoland/deno/tree/v2.9.8) |
| FFmpeg and FFprobe 9.0.2 on macOS | GPLv3+ configuration. [Apple Silicon build](https://ffmpeg.martin-riedl.de/info/detail/macos/arm64/1789931890_9.0.2) · [Intel build](https://ffmpeg.martin-riedl.de/info/detail/macos/amd64/1789931006_9.0.2) · [Builder source](https://git.martin-riedl.de/ffmpeg/build-script) · [FFmpeg source](https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz) |
| FFmpeg and FFprobe 9.1 on Windows | GPLv3 Essentials build. [Release](https://github.com/GyanD/codexffmpeg/releases/tag/9.1) · [Build library list](https://www.gyan.dev/ffmpeg/builds/#libraries) · [FFmpeg source](https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz) |
| whisper.cpp 1.9.5 | MIT. Built from the pinned upstream source for local transcription. The license is included in `whisper-runtime/LICENSE.txt`. [Release and source](https://github.com/ggml-org/whisper.cpp/releases/tag/v1.9.5) |
| aria2 1.37.0 on macOS | GPLv2 or later. Corresponding source, build commands, and component licenses are included in `aria2-runtime`. [Release and source](https://github.com/aria2/aria2/releases/tag/release-1.37.0) |
| Noto Sans CJK SC 2.004 | SIL Open Font License 1.1. The unmodified regular font and its license are included in `caption-fonts`. [Release and source](https://github.com/notofonts/noto-cjk/releases/tag/Sans2.004) |

FFmpeg version and build options are available with `ffmpeg -version`. Its selected upstream licensing terms are available with `ffmpeg -L`.
