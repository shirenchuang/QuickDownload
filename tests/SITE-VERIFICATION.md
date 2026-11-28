# 公开来源验证

2026-11-21（北京时间），Apple Silicon、macOS 26.4.1。站点样本使用 0.8.0 随附的 yt-dlp 2026.10.26、Deno 2.9.8 和 FFmpeg 9.0.2。macOS 引擎发布归档 SHA-256 为 `20d98fa608998eff87d1d35a6e9fb65e4b874639a6cc89addc19da3becde3ef1`。探测使用临时缓存，未使用账号、浏览器 Cookies 或自定义配置。站点结果反映当时的样本、出口与引擎版本。 [随附组件清单](../src-tauri/bundled/tool-versions.json) · [yt-dlp 站点列表说明](https://github.com/yt-dlp/yt-dlp/blob/2026.10.26/supportedsites.md)

## 站点矩阵

除 MDN 下载一行外，表中均为 CLI 元数据探测。格式数是解析出的候选轨道数。合集与搜索仅请求列表条目，独立条目的轨道需要另行探测。

| 来源及公开样本 | 实测动作 | 结果 |
| --- | --- | --- |
| YouTube [Big Buck Bunny](https://www.youtube.com/watch?v=YE7VzlLtp-4)、[Blender Foundation 样本](https://www.youtube.com/watch?v=aqz-KE-bpKQ) | 单条标题、轨道、字幕探测 | 两条均退出 1，收到 HTTP 429 警告及反自动化登录提示。 |
| YouTube [Computerphile 播放列表](https://www.youtube.com/playlist?list=PLzH6n4zXuckpfMu_4Ff8E7Z1behQks5ba) | 浅解析 `1:3`、`4:6` | 每段各 3 条，返回不同的视频 ID 和标题，总数 11。 |
| YouTube `ytsearch3:Blender Studio demo` | 搜索前 3 条 | 3 条，均有标题、ID 和链接。 |
| 哔哩哔哩 [BV13x41117TL](https://www.bilibili.com/video/BV13x41117TL) | 单条标题、轨道、字幕探测 | 有标题、时长，返回 11 个格式，未列出字幕轨道。 |
| 哔哩哔哩 [BV1bK411W797](https://www.bilibili.com/video/BV1bK411W797)、[P2](https://www.bilibili.com/video/BV1bK411W797?p=2) | 合集浅解析 `1:3`，单独解析 P2 | 合集有总标题，3 个子链接带 `p=1…3`，子项无标题。P2 有实际标题、97.941 秒和 9 个格式。 |
| 哔哩哔哩 `bilisearch3:Blender`、[首条详情](https://www.bilibili.com/video/av528990022) | 搜索前 3 条，探测首条 | 3 个搜索项有链接和 ID，子项未提供标题。首条详情返回完整标题和 15 个格式。 |
| 哔哩哔哩音频 [au1003142](https://www.bilibili.com/audio/au1003142) | 音频及字幕元数据 | 1 个音频格式，字幕标为 `origin`，扩展名为 LRC。 |
| SoundCloud [公开音轨](https://soundcloud.com/ethmusic/lostin-powers-she-so-heavy)、`scsearch3:Creative Commons` | 单音轨和搜索 | 单条有标题、143.206 秒和 1 个格式。搜索有 3 条带标题和链接的结果。 |
| TikTok [公开样本](https://www.tiktok.com/@patroxofficial/video/6742501081818877190) | 单条探测 | 有标题、27 秒和 8 个格式，未列出字幕轨道。 |
| Instagram [公开 Reel](https://www.instagram.com/reel/Chunk8-jurw/) | 单条探测 | 返回备用标题 `Video by instagram` 和 9 个格式，未返回时长。 |
| Vimeo [字幕样本](https://vimeo.com/76979871)、[公开播放器样本](https://player.vimeo.com/video/54469442) | 两条单独探测 | 前者退出 1，站点要求登录。后者退出 1，HTTP 403。 |
| X [视频样本](https://twitter.com/freethenipple/status/643211948184596480)、[直播回放样本](https://twitter.com/ViviEducation/status/1136534865145286656) | 两条单独探测 | 前者退出 1，未找到视频。后者退出 1，站点返回直播已不存在。 |
| [The Changelog 官方 RSS](https://changelog.com/podcast/feed) | 浅解析 `1:3`、`4:6`、`1,3,5` | 当时共 1,020 集，两页各 3 条且无重合。离散选择返回同一列表中的第 1、3、5 集。 |
| [HLS.js 的 Mux 公开测试流](https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8) | 点播主清单探测 | 5 个格式，高度为 184、288、480、720、1080。 |
| [MDN 视频示例](https://developer.mozilla.org/shared-assets/videos/flower.mp4) | 直接媒体探测、实际下载、ffprobe 检查 | 1 个格式。完整文件为 1,128,375 字节、5.055 秒，H.264 960×540 和 AAC。 |

视频、音频、合集和平台搜索样本来自公开链接及固定版的上游测试。MDN 示例页提供视频下载链接。 [yt-dlp 提取器样本源码](https://github.com/yt-dlp/yt-dlp/tree/2026.10.26/yt_dlp/extractor) · [MDN 视频示例页](https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/video) · [HLS.js 演示源码](https://github.com/video-dev/hls.js/blob/master/demo/basic-usage.html)

## 使用同版本复测

在仓库根目录运行。先核对版本。列表和查询只用元数据参数，输出写入临时目录。站点返回的临时播放地址可能包含签名参数，分享结果时只保留标题、计数和错误类别。

```sh
qd_bundle="$PWD/src-tauri/bundled"
qd_check_dir=$(mktemp -d /tmp/quickdownload-site.XXXXXX)
qd_yt() {
  "$qd_bundle/yt-dlp-runtime/yt-dlp" --ignore-config --no-plugin-dirs --no-colors \
    --encoding utf-8 --extractor-retries 1 --socket-timeout 8 --retries 0 \
    --cache-dir "$qd_check_dir/cache" --ffmpeg-location "$qd_bundle/ffmpeg" \
    --js-runtimes "deno:$qd_bundle/deno" "$@"
}
qd_one() {
  qd_yt --dump-single-json --skip-download --no-playlist -- "$1"
}
qd_list() {
  qd_yt --dump-single-json --skip-download --yes-playlist --flat-playlist \
    --playlist-items "$1" --ignore-no-formats-error -- "$2"
}
qd_yt --version
qd_one 'https://www.bilibili.com/audio/au1003142' > "$qd_check_dir/audio.json"
qd_list '1:3' 'bilisearch3:Blender' > "$qd_check_dir/search.json"
qd_list '1,3,5' 'https://changelog.com/podcast/feed' > "$qd_check_dir/rss.json"
qd_yt --no-playlist --no-overwrites --max-filesize 2M --windows-filenames \
  -P "$qd_check_dir" -o 'mdn.%(ext)s' --print 'after_move:filepath' \
  -- 'https://developer.mozilla.org/shared-assets/videos/flower.mp4'
"$qd_bundle/ffprobe" -v error -show_entries format=duration,size:stream=codec_type,codec_name,width,height \
  -of json "$qd_check_dir/mdn.mp4"
```

## 客户端检查

- 0.8 的哔哩哔哩浅解析将上述两个样本的子项显示为「未命名媒体」。当前源码的分 P 列表使用合集标题和实际 P 编号。搜索保留站点已有标题，并发补查最多 4 条缺标题的站内链接，单条最多等 6 秒。其余条目使用视频 ID 或结果编号。确定性回归验证结果顺序、详情补查上限、已有标题、站外链接及失败回退。运行 `cargo test --manifest-path src-tauri/Cargo.toml playlist_json_tests::`。 [yt-dlp 哔哩哔哩提取器](https://github.com/yt-dlp/yt-dlp/blob/2026.10.26/yt_dlp/extractor/bilibili.py) · [客户端解析测试](../src-tauri/src/engine.rs)
- 0.9.0 Apple Silicon 发布构建实测显示该合集的 P 编号。站内查询 `Blender` 遇到 HTTP 412。另一次查询 `Blender Studio` 返回 10 条，取得 3 条实际标题，另外 7 条显示视频 ID。
- 0.9 开发源码用同一套引擎运行了两项原生媒体回归，验证本地分轨 HLS、队列下载和重开、英语与法语字幕输出及嵌入。按 README 启动本地媒体样本，运行 `cargo test --manifest-path src-tauri/Cargo.toml smoke::real_ -- --ignored`。 [复测环境](../README.md#验证)
- 同日复查确认了三种错误形态。YouTube 单条返回 429 警告及反自动化错误，采用客户端列表参数时退出 0，但只返回标题和封面，未返回可下载轨道或字幕。哔哩哔哩搜索 `Blender` 返回 HTTP 412 和 `entries: [null]`。Vimeo 字幕样本再次返回 `logged-in`。当前解析器对这些响应显示对应的中文提示，有效列表或轨道仍照常返回。运行 `cargo test --manifest-path src-tauri/Cargo.toml probe_error_tests::` 可复查错误处理、预期的部分结果和 URL 脱敏。 [客户端解析错误处理](../src-tauri/src/engine.rs)
- 0.11 macOS 开发构建使用「全部平台」搜索 `Blender Studio`，每个平台请求最多 10 条。实测 YouTube 和 SoundCloud 各返回 10 条，哔哩哔哩返回 HTTP 412。界面分别显示三个来源状态，并可继续查看和筛选全部 20 条有效结果。 [跨平台搜索实现与测试](../src-tauri/src/engine.rs)
- 0.22 用随附引擎复查用户报告的链接。抖音 [精选页链接](https://www.douyin.com/jingxuan?modal_id=7687104957715156287) 转成 [视频详情页](https://www.douyin.com/video/7687104957715156287) 后进入 Douyin 提取器并识别 ID。无 Cookies 时详情请求返回 HTTP 403，提取器提示需要当前 Cookies。[YouTube 样本](https://www.youtube.com/watch?v=5eON_8rgKzk) 在解析阶段返回 HTTP 429，随后要求在浏览器确认身份。两项的单条解析提示可打开浏览器和网站登录设置。 [解析错误处理](../src-tauri/src/engine.rs)
- 0.47.0 随附引擎在同一网络无 Cookies 复测这两个链接。抖音已识别视频 ID，详情请求仍返回 HTTP 403 并要求 Cookies。YouTube 仍返回 HTTP 429 并要求确认身份。界面使用模拟响应验证了打开抖音详情页、保存网站登录状态后重试、YouTube 等待结束后恢复重试，以及默认合并分离音视频轨的队列参数。 [下载选项](../src/MediaDetails.tsx)

## yt-dlp 2026.11.23 复测

2026-11-29（北京时间），Apple Silicon。使用新版官方归档、现有随附的 Deno 和 FFmpeg、临时解析缓存及默认网络，无登录状态。哔哩哔哩 `BV13x41117TL` 返回 11 个格式，The Changelog RSS 按 `1,3,5` 返回 3 个条目。此前报告的 YouTube 视频仍返回 HTTP 429 并要求确认身份。用新版引擎执行本地媒体回归，9 项通过，覆盖分离轨道合并、软字幕 MP4 和任务重开。 [官方发布说明](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.11.23)
