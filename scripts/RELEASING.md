# 本地试用安装包

更新版本时同步检查 `package.json`、`package-lock.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock` 和 `src-tauri/tauri.conf.json`。把当次构建的工具目录留到安装包验证完成，便于逐文件核对。

工具准备脚本使用 CMake 从固定源码构建随附的 whisper.cpp。macOS 构建使用 Xcode 命令行工具，Windows 构建使用 MSVC。Windows 交叉打包可复用已经按相同版本和架构构建的 Windows 工具目录。

macOS 的 aria2c 从锁定的官方源码构建。安装包随附源码、许可证和构建指令，`verify-macos-bundle.py` 同时核对这些文件和可执行文件架构。Windows x64 的应用内安装使用官方 ZIP，并核对程序内固定的文件大小和 SHA-256。

运行 **Desktop installers** 时建议选择 `main`。试用构建会缓存 Rust 依赖、锁定的工具归档和本机构建的 Whisper、aria2c。复用归档时重新校验锁定的 SHA-256。复用本机工具时核对缓存文件并实际启动检查。运行镜像变更或缓存无效时重新构建。正式签名工作流会从锁定源重新准备媒体工具。

试用构建发布前会检查 macOS 镜像和 Windows NSIS 的内容。Windows 会安装该次生成的安装包，用客户端下载本机测试视频，再重开核对历史。三平台通过后，从同一构建下载三个安装包和 `QuickDownload-preview-checksums`，把 DMG、EXE、`SHA256SUMS.txt` 和 `SOURCE-COMMIT.txt` 放到同一目录。确认源码属于主分支，再建立完整提交对应的预览 Release。

```sh
git fetch origin main --tags
python3.12 scripts/release-installer-checks.py public-preview v0.192.53 /绝对路径/已验证预览目录
```

此命令核对远端发布标签、源码和本地清单，先补齐已验证的清单，再把缺少的安装包附到预览 Release。发布后核对远端资产的大小及 SHA-256，并以未登录请求验证下载内容。重复执行会跳过一致的资产。在发布正文给出三平台直链，标明预览的签名状态、工具源码和许可证。 [GitHub 发布资产](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases) · [第三方组件声明](notices/THIRD-PARTY-NOTICES.md)

也可以在 `main` 运行 **Publish preview installer downloads**，填写已有预览标签和同一提交的 **Desktop installers** 成功运行编号。工作流从 GitHub Actions 直接取得这批安装包，再执行同一组发布校验。

正文中的「三平台验证记录」链接指向对应的 **Desktop installers** 运行。客户端优先使用直接下载，较早的预览版可通过验证记录查找 Actions ZIP。此类 ZIP 需登录 GitHub，且有保留期限。 [GitHub Actions 下载说明](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts)

## 公开版本的签名安装包

在 GitHub Actions 从 `main` 手动运行 **Signed desktop installers**，填写已有 Release 的标签，例如 `v0.191.0`。工作流先核对该标签在主分支中的提交，以及前端、Rust 和 Tauri 的版本号。选中 `verify_only` 可单独核对源码，例如在配置签名前验证现有标签。

在仓库的 Actions 环境配置下列变量和机密。可将环境的部署分支限定为 `main`。 [GitHub Actions 环境](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments)

| 环境 | Variables | Secrets |
| --- | --- | --- |
| `macos-signing` | `APPLE_SIGNING_IDENTITY` 为完整的 Developer ID Application 身份，`APPLE_TEAM_ID` 为十位 Team ID | `APPLE_CERTIFICATE` 为 Base64 编码的 P12，`APPLE_CERTIFICATE_PASSWORD` 为 P12 的密码，`APPLE_API_ISSUER` 和 `APPLE_API_KEY` 为 App Store Connect API 的 Issuer ID 和 Key ID，`APPLE_API_KEY_P8` 为私钥文件正文 |
| `windows-signing` | `AZURE_CLIENT_ID`、`AZURE_TENANT_ID`、`AZURE_SUBSCRIPTION_ID`、`WINDOWS_SIGNING_ENDPOINT`、`WINDOWS_SIGNING_ACCOUNT`、`WINDOWS_SIGNING_PROFILE`、`WINDOWS_SIGNING_SUBJECT` | Azure 通过 GitHub OIDC 登录 |

macOS 使用 Developer ID Application 签名。工作流核对 DMG 和挂载后应用的签名及公证票据，并检查包内工具架构。 [Tauri 的 macOS 签名与公证说明](https://v2.tauri.app/distribute/sign/macos/)

Windows 使用 Azure Artifact Signing 的公开信任证书配置。向 GitHub Actions 对应的 Azure 身份授予该配置的签名权限。联邦凭据的主题绑定仓库和 `windows-signing` 环境，例如 `repo:shirenchuang/QuickDownload:environment:windows-signing`。`WINDOWS_SIGNING_SUBJECT` 使用配置签发的证书在 PowerShell 的 `Get-AuthenticodeSignature` 中显示的完整 Subject。工作流校验应用及安装器的发布者、时间戳和签名，再从安装器核对内嵌的应用与工具。 [Azure Artifact Signing Action](https://github.com/Azure/artifact-signing-action) · [GitHub 与 Azure 的 OIDC 配置](https://docs.github.com/en/actions/how-tos/secure-your-work/security-harden-deployments/oidc-in-azure)

三平台通过后，在该次 Actions 运行的 Artifacts 下载 `QuickDownload-版本号-signed-installers`。其中有三种安装包、`SHA256SUMS.txt` 和 `SOURCE-COMMIT.txt`。上传至对应 Release 前，核对 `SOURCE-COMMIT.txt` 与发布标签、复核 SHA-256，并按第三方声明准备随包工具所需的对应源码。发布通过 Release 页面另行确认。 [第三方组件声明](notices/THIRD-PARTY-NOTICES.md)

## macOS Apple Silicon

在项目目录准备资源并构建 DMG。

```sh
npm ci
python3 scripts/stage-tools.py --target macos-arm64
npm run tauri -- build --ci --target aarch64-apple-darwin --bundles app,dmg -- --locked
```

使用 `hdiutil verify` 验证 DMG。把镜像只读挂载到 `/tmp` 下的临时目录，使用 `codesign --verify --deep --strict` 检查应用，然后复制应用进行启动测试。测试时用 `open --env QUICKDOWNLOAD_DATA_DIR=/绝对路径/测试目录` 让下载历史和配置写入独立目录。

## macOS Intel

在独立的构建目录中准备 Intel 版工具并构建。项目仍使用 macOS 12 作为最低系统版本。

```sh
rustup target add x86_64-apple-darwin
python3 scripts/stage-tools.py --target macos-x64
npm run tauri -- build --ci --target x86_64-apple-darwin --bundles app,dmg -- --locked
```

挂载 Intel 镜像后，在镜像内的 `QuickDownload.app` 上运行 `python3 scripts/verify-macos-bundle.py /实际挂载路径/QuickDownload.app --target macos-x64 --version 版本号`。脚本会核对主程序、三个独立工具及 yt-dlp 运行库的架构和最低系统版本。最终验收在 Intel 上打开应用、下载带分轨和字幕的测试素材，并在「下载工具」检查一次引擎更新。CI 的 Intel 构建会用安装包内的工具运行真实媒体回归。 [Intel CI 运行器](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#standard-github-hosted-runners-for-public-repositories)

## Windows x64

可在 Windows 使用项目 README 中的构建命令。已有 Mac 交叉编译环境时，使用包含 `cargo-xwin`、NSIS 和 Windows SDK 的构建目录，并在那里维护 Windows 工具资源。每次构建前同步应用源文件、锁文件、配置、图标和权限定义。[Tauri Windows 交叉编译](https://v2.tauri.app/distribute/windows-installer/#build-windows-apps-on-linux-and-macos)

在同步后的交叉编译目录运行下面的命令。可在 Windows 构建环境使用 `python scripts/stage-tools.py --target windows-x64` 准备媒体工具，再复制完整的 `src-tauri/bundled` 到交叉编译目录。归档路径和哈希来自项目的工具锁文件。

```sh
npm run tauri -- build --ci --no-sign --runner cargo-xwin --target x86_64-pc-windows-msvc --bundles nsis -- --locked
```

从项目根目录运行验证脚本，参数指向同一次 Windows 构建中的安装包、链接产物和工具目录。脚本会验证 NSIS 归档、解包文件哈希、主程序和关键工具的架构，以及主程序的图形子系统。

```sh
python3 scripts/verify-windows-installer.py /绝对路径/安装包.exe \
  --app /绝对路径/Windows构建目录/release/quickdownload.exe \
  --tools /绝对路径/交叉编译目录/src-tauri/bundled \
  --seven-zip /绝对路径/7zz \
  --scratch-dir /绝对路径/交叉编译目录
```

将已验证的文件保存为带版本号的产物。为该版本单独生成 SHA-256 清单，并在清单所在目录运行 `shasum -a 256 -c 清单文件` 复核。

### Windows 实机验收

可在 GitHub Actions 的 **Desktop installers** 手动运行时填写 `windows_smoke_run`，对该构建记录里的 Windows x64 安装包复测。工作流会在 Windows 运行器安装、下载本机测试视频并在重开后核对历史。运行日志包含安装包 SHA-256。

同时填写旧版构建的 `windows_upgrade_from_run` 可测试覆盖升级。工作流先用旧版下载，在同一位置安装新版，再用原测试数据目录打开应用。检查历史和旧文件的 SHA-256 后，新版会再下载另一条音视频。本地可给 `scripts/verify-installed-windows.ps1` 传入新版的 `-InstallerPath` 和旧版的 `-PreviousInstallerPath` 执行同一流程。

在 Windows x64 测试机或虚拟机上运行 NSIS 安装包。如果系统缺少 WebView2，安装包会联机下载安装。完成安装并确认 QuickDownload 窗口能正常打开，关闭应用，再从源码目录打开两个 Windows PowerShell 窗口。把下面的路径替换为实际安装路径。

在第一个窗口用 Python 3 启动本地媒体测试服务。FFmpeg 路径只对这个 PowerShell 窗口生效。

```powershell
$env:PATH = 'C:\安装路径\QuickDownload\tools;' + $env:PATH
py -3 .\tests\media_fixture.py
```

待测试服务启动后，在第二个窗口执行下列命令。脚本通过 Windows UI Automation 解析链接、加入队列、验证输出文件的音视频轨道，并重启应用检查下载历史。测试数据保存在脚本输出的临时目录。

```powershell
.\scripts\smoke-windows.ps1 -AppPath 'C:\安装路径\QuickDownload\quickdownload.exe'
```

看到 `PASS` 后，保留终端输出，方便与对应版本的安装包一起核对。

从 0.4.0 开始，可在测试机上继续检查本次保存位置和计划下载。保持上面的媒体服务运行。

1. 解析 `http://127.0.0.1:44581/fixture.mp4`。在下载选项底部点击「更改」，选择一个临时目录，再将「计划开始」设为至少五分钟后。
2. 加入队列，确认任务显示「已计划」和设定的时间。点击该任务的「立即排队」。完成后，从「历史记录」定位成品，确认 MP4 位于上一步选择的临时目录。
3. 解析 `http://127.0.0.1:44581/page.html`，保留默认保存位置，将「计划开始」设为两分钟后并加入队列。等任务自动完成，在「历史记录」中确认成品保存到了默认下载目录。

从 0.5.0 开始，完成上述下载后，在「历史记录」中搜索其中一条，选择「导出历史 → 当前搜索结果」。分别保存 CSV 和 JSON，并打开导出文件，核对其中的来源链接、成品路径、完成时间和下载设置。

从 0.6.0 开始，可以用已安装的 yt-dlp 生成单条测试归档。将路径替换为实际安装目录。

```powershell
$archive = Join-Path ([IO.Path]::GetTempPath()) ("QuickDownload-smoke-" + [guid]::NewGuid() + ".txt")
& 'C:\安装路径\QuickDownload\tools\yt-dlp-runtime\yt-dlp.exe' `
  --ignore-config --skip-download --force-write-archive --download-archive $archive `
  'http://127.0.0.1:44581/fixture.mp4'
$archive
```

在「设置 → 下载归档」导入这个文件并启用跳过。解析同一测试链接，导出格式选用当前历史中尚未保存的格式。入队后应显示「归档跳过」。点击「忽略归档并重新下载」，确认成品出现在历史记录中。

从 0.7.0 开始，可用两条测试素材验证清单导入与原始格式。把以下内容保存为 UTF-8 CSV，在「批量添加 → 导入链接文件」选择该文件并解析。

```csv
标题,来源链接
原始视频,http://127.0.0.1:44581/original.mkv
原始音频,http://127.0.0.1:44581/original.wav
```

只选视频条目并使用「随来源」格式，确认产物是 MKV。再选音频条目，使用「原始音轨」，确认产物是 WAV。可用 Windows 的 `Get-FileHash` 对比成品与直接从测试服务保存的同名文件。

从 0.8.0 开始，可以解析 `http://127.0.0.1:44581/original.mkv?size-test=1`。在「大小限制」选择「最终成品合计」，把最大大小设为 0.5 MiB 后入队。任务应显示「大小不符」和实际大小。重启后点击「仍然保存成品」，确认历史记录中的成品可打开。然后在「管理预设」导出包含大小限制的自定义预设，再导入该 JSON，核对设置和同名处理。

从 0.9.0 开始，可解析 `http://127.0.0.1:44581/page.html`，使用「创作素材包」下载，再从历史记录打开「查看成品清单」。核对视频、字幕和封面可逐个定位。将视频移到一个临时位置，刷新清单，确认主成品缺失提示与剩余文件。

继续解析 `http://127.0.0.1:44581/editing-source.mp4`，应用「剪辑兼容 MP4」预设并入队。用随安装包提供的 `ffprobe.exe -v error -show_entries stream=codec_type,codec_name -of csv=p=0 <成品路径>` 确认成品是 H.264 和 AAC。测试源同为 MP4，轨道的编码为 MPEG-4 Part 2 和 MP3。

从 0.10.0 开始，解析 `http://127.0.0.1:44581/page.html` 后应用「创作素材包」预设。在「截取片段」依次添加 `0:04` 到 `0:06`、`0:01` 到 `0:02`，确认历史清单内的片段 001 约 2 秒、002 约 1 秒。第二段英语字幕应从片段开头计时。

从 0.11.0 开始，解析本地样本后点击「预览计划」，核对保存位置和待入队数量。下载完成后再次预览同一选项，确认标为重复，显式另存会在另一个目录生成文件。再切换到音频导出，选择 ALAC 与 Vorbis，确认成品分别为 M4A 和 OGG，可用内置 ffprobe 核对音轨编码。

从 0.12.0 开始，可解析 `http://127.0.0.1:44581/subscription.xml`，用批量筛选检查字幕等字段，并用「补查」加载详情。再将同一链接添加为订阅，启用连续已检查条目提前结束。首轮核对扫描 100 项，立即检查核对提前结束和扫描 10 项，再用「完整扫描」核对扫描 100 项。

从 0.13.0 开始，解析 `http://127.0.0.1:44581/plan-choices.smil`，在「预览计划」点击「核对成品与处理方式」。核对预计文件名、所选格式和源媒体大小，返回后确认队列没有新增。再为本次任务选择一个测试目录，将高级格式选择式设为 `99999` 后直接入队。任务失败后从详情选择「调整选项后重试」，清空格式选择式并保存，确认新任务按修订后的设置下载，成品放在原选定位置。

从 0.14.0 开始，解析 `http://127.0.0.1:44581/page.html`，在「下载筛选」填写 `title = 'unrelated fixture'`。预览核对应该显示筛选原因，确认入队后应显示「筛选跳过」。打开筛选结果，改为 `title ^= 'QuickDownload'` 后保存并重试，确认成品出现。再在「网络与登录」选择仅 IPv4，绑定 `127.0.0.1`，确认本地链接仍可解析。把 IP 版本改为仅 IPv6 并保留地址，应提示地址与版本不符。测试后还原连接设置。

从 0.15.0 开始，解析 `http://127.0.0.1:44581/page-native.html`，选择只下载字幕、原格式和全部人工字幕。历史记录的成品清单应分别列出英语 ASS 和法语 VTT，内容与服务器文件一致。再选择视频加英语字幕，截取 3 至 5 秒，分别用 ASS 和 LRC 下载。两个文件的第一条字幕应从零开始，且只包含区间内的内容。

从 0.16.0 开始，解析 `http://127.0.0.1:44581/dual-audio.mkv`，用素材包保存视频和「原始音轨」。历史记录应显示视频和两份独立音频。再使用「视频 + WAV 音轨」预设，对 `page.html` 添加两个截取区间。确认每个视频片段均有对应 WAV，且音频内容与视频片段一致。

从 0.17.0 开始，在历史记录打开「合并视频」，从成品清单选取两个视频或片段。移动其中一项的位置，选择兼容 MP4 并保存到新文件。播放成品核对所选顺序和播放时长。另选规格一致的两个片段测试快速 MKV，核对轨道。测试保存取消和文件重名，并确认源文件保持原样。

从 0.18.0 开始，启动 `python3 tests/transfer_fixture.py`，解析 `http://127.0.0.1:44582/hls-backend.m3u8?run=windows-hls&reject=native`。选择 MP4，在「下载网络」选择「yt-dlp 原生」和「遇到缺失分片 → 中止下载」。打开失败详情，确认显示「媒体分片不可用」。选择「调整选项后重试」，切换到 FFmpeg，核对重试后生成约 12 秒的 MP4，包含 H.264 视频和 AAC 音频。另将下载器保存为自定义预设，导出并重新导入，确认预设保留该设置。

从 0.19.0 开始，解析 `http://127.0.0.1:44582/hls-discontinuity-master.m3u8?run=windows-hls-sections`，在「HLS 分段」点击识别并选中两段。在「预览计划」核对成品与处理方式，确认列出 HLS 001 和 HLS 002 两个文件名。入队后在历史记录核对两个可播放的 MP4，约 4 秒和 8 秒。再测试 `hls-discontinuity.m3u8?run=windows-hls-fallback&fallback=1`，任选一段下载并确认任务提示改用整条下载，保存目录中没有替换成整条的视频。

从 0.20.0 开始，解析 `http://127.0.0.1:44582/batch-merge.xml`，全选后打开「下载后合并」，选择兼容 MP4，指定名称，核对预览中的条目顺序和合集保存位置。入队后在历史记录确认两份原视频和一份 3 秒合集，合集先蓝后红。再下载一次相同设置，确认复用两份原成品及已有合并任务。另在来源项等待下载期间退出再打开，确认合集仍按原顺序等候。

继续用 `http://127.0.0.1:44581/master.m3u8` 打开「可用轨道」。确认「视频分轨带音频」默认勾选，列表显示「带音频 · 自动合并」。选用视频分轨后，预览应显示视频和音轨的两个格式 ID，下载生成有声 MP4。取消勾选后再下载同一视频轨，确认列表标注「仅视频 · 无声」，预览只显示视频 ID，成品为无声 MP4。

从 0.21.0 开始，用 `http://127.0.0.1:44581/master-multi-audio.m3u8` 验证自选音轨。选视频分轨，打开「指定音轨」，依次选 French 和 English，启用「写入语言和媒体信息」。在下载计划核对视频与两个音轨的先后。用内置 ffprobe 检查 MP4 有两条独立音轨，语言标签按顺序为 `fra` 和 `eng`。用播放器在法语与英语轨之间切换，核对各自对应的测试音。

从 0.22.0 开始，批量添加 `master-multi-audio.m3u8` 和 `muxed-languages.mpd` 的测试服务地址。将首选音轨设为日语，其次为法语。下载计划应显示第一个条目的独立法语音轨和第二个条目的加拿大法语内置音轨。改为只接受加拿大法语并选择无匹配时停止，前者应显示明确原因，后者仍可下载。将偏好保存为预设，同时验证编辑现有订阅后，下次新入队的条目使用新偏好。

从 0.23.0 开始，批量添加本地测试服务的 `fixture.mp4`、`playlist.html` 和 `page.html`。先关闭网站登录状态，确认第二条显示解析失败。取消勾选第三条并选择 MKV，导入包含 `127.0.0.1` 的 `playlist_fixture=allowed` 的测试 Cookies，再点击第二条的「重试此链接」。确认播放列表可分页，新增条目位于第二个输入的位置且等待手动勾选，第三条和 MKV 设置保留。

从 0.24.0 开始，解析本地测试服务的 `page-subtitle-formats.html`。选择「字幕」「全部人工字幕」和「原格式」，在「来源格式优先级」依次添加 ASS、VTT。核对下载计划显示 ASS、VTT、SRT，实际文件应为英语 ASS、法语 VTT 和德语 SRT。把 VTT 移到第一位后再次下载，确认英语字幕变成 VTT。将偏好保存为预设，导出、导入后再次应用并核对顺序。

从 0.25.0 开始，将并发数设为 1。暂停队列后依次加入传输测试服务的 `transfer-site-limit.html?run=windows-429`、`transfer-site-peer.html?run=windows-429`，以及普通媒体测试服务的 `fixture.mp4`。恢复队列，第一项应显示「站点限流」和自动重试时间，第二项等待，第三项正常下载。退出并重新打开应用，确认等待时间仍保留。到期后第一项应先重试并成功，随后第二项完成。用 `transfer-site-limit-always.html?run=windows-429-persistent` 验证再次收到 429 后任务进入「需处理」。

从 0.26.0 开始，将传输测试服务上的 `probe-throttle.html?run=windows-share`、`transfer-site-peer.html?run=windows-share` 和普通媒体测试服务上的 `page.html` 一起解析。确认前两项显示一致的最早可重试时间，第三项仍可加入队列。添加同端口的 `subscription-throttle.xml?run=windows-share` 作为订阅，确认来源卡片显示同一等待时间，另一测试端口的订阅可以立即检查。同站点等待结束后再次检查并核对之前的下载和勾选状态。

从 0.27.0 开始，可用新的 `run` 值先批量解析两套测试服务上的普通媒体，保留已经解析的结果。再用同站点订阅或解析触发 429，然后打开之前的项目并点击「核对成品与处理方式」。确认受限条目显示原等待时间，另一站点仍显示核对结果，原选项和「加入队列」操作可用。可用 `queue::site_limit_tests::` 验证限流与恢复路径。

从 0.28.0 开始，可用 `queue::site_limit_tests::batch_details_and_hls_identification_keep_the_same_site_wait` 验证清单 HLS 识别与批量详情共用等待状态。界面验收时，先识别正常的 `hls-discontinuity-master.m3u8` 并勾选分段，再用同站点的订阅触发 429。点击「重新识别 HLS 分段」，确认原勾选保留、重试按钮等待到期，原有分段仍可加入队列。

从 0.29.0 开始，在「下载队列」或「历史记录」打开「任务文件」。选择有不同格式设置的媒体任务导出 JSON。在接收端切换为不同的保存目录后打开文件，核对每项的预览和选集编号，取消勾选其中一项并确认。重启后待下载项目仍使用导入的设置。再次打开文件时，已加入的同样任务应显示为重复。原始链接保存在任务文件里。

从 0.30.0 开始，在「来源订阅」打开「订阅文件」，把已完成首次检查的 RSS 来源连同已检查记录导出。在另一个数据目录导入，确认规则、频率和下载设置。导入后先确认来源为暂停状态，再启用并检查。原有条目不会重新入队，符合筛选的新条目使用接收端设置入队。再次导入时会标记已有来源。

从 0.31.0 开始，解析本地测试服务的 `page.html`，选择素材包并保存字幕、封面、简介、来源信息和来源快捷方式。启用自定义文件名，在下载计划点击「核对成品与处理方式」。核对预览中的字幕语言、封面扩展名和快捷方式扩展名。Windows 快捷方式为 `.url`，macOS 为 `.webloc`。下载后核对实际成品文件名。

从 0.35.0 开始，在历史记录检查有声、无声及双语样本。打开「查看成品清单 → 规格」，核对时长、音轨数量、语言、分辨率和内嵌字幕。点击「用默认播放器打开」并确认打开的是所选文件。返回清单后预览字幕原文，核对时间戳和文字。移动一份成品后复查读取失败是否提供刷新和定位的恢复方式。

从 0.36.0 开始，对本地 `page.html` 选用 M4A 或 MP4，再启用自定义媒体标签。填写含中文和标点的标题、作者、专辑及年份，预览计划并保存为预设。下载后在成品规格核对文件内标签，检查文件名与原始来源信息。切换为 WAV 检查界面可填的字段，再试一次导出和导入预设。

从 0.37.0 开始，安装应用后从浏览器或系统打开 `quickdownload://add?url=http%3A%2F%2F127.0.0.1%3A44581%2Fpage.html`。在应用已退出和已运行两种状态分别检查待处理通知，确认原草稿保留。打开检查窗口，取消后重新查看，再点「解析链接」处理。加入下载前可以继续修改下载选项。Windows 可用 PowerShell 的 `Start-Process` 打开该链接。macOS 可用 `open`。 [Tauri 桌面深度链接测试](https://v2.tauri.app/plugin/deep-linking/#testing)

从 0.52.0 开始，在「设置 → 从浏览器发送链接」导出扩展并解压。分别在 Chrome 和 Edge 加载含 `manifest.json` 的文件夹。测试工具栏发送页面、右键发送链接和媒体地址、选中文字中含重复链接三种情况。确认浏览器保留原标签页，桌面版收到的链接保留查询参数和时间点，且仍由用户确认后才解析。 [Chrome 加载说明](https://developer.chrome.com/docs/extensions/get-started/tutorial/hello-world#load-unpacked) · [Edge 加载说明](https://learn.microsoft.com/en-us/microsoft-edge/extensions/getting-started/extension-sideloading)

从 0.55.0 开始，在历史成品规格打开「生成字幕」。用新的数据目录测试首次下载模型，等待就地显示转写选项。选择一条非默认音轨，分别验证取消、保存字幕、打开输出文件夹和原成品保持一致。可用 `transcription::tests::generates_history_subtitles_from_a_nondefault_audio_stream` 验证实际选轨和带时间轴的 SRT。

从 0.56.0 开始，解析本地 `video-picture.mpd` 并选用 MKV。在「源画面规格」分别限制为 SDR（最高 24 fps）和 HDR（59.94 至 60 fps），核对下载计划、队列及成品规格。再试只有杜比视界时停止、仅优先 HLG 时回退、手动选轨覆盖和预设恢复。可运行 `smoke::source_picture_preferences_match_preview_and_real_output` 验证真实下载。

从 0.57.0 开始，可用 `smoke::guarded_batch_pauses_only_its_own_work_and_resumes_after_reopen` 验证批次阈值。在界面选择失败 1 次后暂停，核对下载计划、队列的「查看本批」和「继续批次」。设置四个并发，验证本批保留失败后的任务，其他来源继续，重启后本批仍然暂停。

从 0.58.0 开始，可用 `smoke::archive_boundaries_include_local_duplicates_and_late_metadata_matches` 验证归档命中和任务恢复路径。在批次中间放置一条已保存的普通视频，打开「批次控制 → 遇到已归档条目时暂停本批」。在计划核对预计暂停点，然后确认归档跳过、后续等待、重启恢复，以及全局跳过关闭时其他任务的行为。

从 0.59.0 开始，在「批次控制 → 成功几项后暂停」设为 2，使用含归档、失败及筛选跳过的批次。确认成功保存两项后余项仍在队列，重启后点击继续可接续。用 `success_cap` 测试组核对并发、恢复保存和大小超限后手动保存的计数。
