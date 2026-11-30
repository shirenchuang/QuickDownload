use crate::model::{audio_preference::Fallback, DownloadOptions};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

const MAX_NOTICES: usize = 10;
static HTTP_STATUS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\bhttp(?:/\d(?:\.\d)?)?(?: +(error|status(?: +code)?))?[: ]+([45]\d\d)\b")
        .expect("HTTP status pattern")
});

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DiagnosticStage {
    Preparing,
    InvokingTool,
    Downloading,
    Processing,
    Saving,
}

impl DiagnosticStage {
    fn label(self) -> &'static str {
        match self {
            Self::Preparing => "准备下载",
            Self::InvokingTool => "启动下载组件",
            Self::Downloading => "下载媒体",
            Self::Processing => "处理媒体与素材",
            Self::Saving => "保存成品",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum IssueKind {
    Login,
    VideoPassword,
    BrowserCookies,
    Proxy,
    Access,
    Throttle,
    Timeout,
    Network,
    Fragment,
    HlsSplit,
    HlsAlignment,
    HlsSection,
    BatchMerge,
    Region,
    Unavailable,
    Unsupported,
    Drm,
    Format,
    AudioLanguage,
    VideoCodec,
    VideoCodecAndAudioLanguage,
    VideoPicture,
    VideoPictureCombined,
    VideoQuality,
    Subtitle,
    ChapterMissing,
    ChapterTimesMissing,
    SourceCover,
    SourceCoverMissing,
    RemovalWholeVideo,
    RemovalSourceTime,
    RemovalFailed,
    Runtime,
    Transcription,
    Live,
    LiveSourceUnavailable,
    LiveLimitUnsupported,
    Storage,
    Output,
    Processing,
    ProResColor,
    Http,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WebsiteRecovery {
    Login,
    Network,
}

impl IssueKind {
    fn website_recovery(self) -> Option<WebsiteRecovery> {
        match self {
            Self::Login | Self::BrowserCookies => Some(WebsiteRecovery::Login),
            Self::Proxy | Self::Network | Self::Timeout => Some(WebsiteRecovery::Network),
            _ => None,
        }
    }

    fn advice(self) -> (&'static str, &'static str) {
        match self {
            Self::RemovalWholeVideo => (
                "移除后需要至少保留一段视频",
                "选择「调整选项后重试」，缩短或取消部分移除区间。",
            ),
            Self::RemovalSourceTime => (
                "无法核对片段移除的时间",
                "重新解析原链接并核对时长。请使用点播视频，并把移除区间设在视频时长以内。",
            ),
            Self::RemovalFailed => (
                "成品未通过片段移除校验",
                "重新解析原链接并核对移除起止时间，或调整选项后重试。",
            ),
            Self::Login => (
                "网站要求登录",
                "在浏览器确认账号可以播放此媒体，然后检查设置 → 网络与登录里的登录来源。",
            ),
            Self::VideoPassword => (
                "作品密码需要核对",
                "输入此作品的访问密码，然后重试下载。",
            ),
            Self::SourceCover => (
                "所选来源封面不可用",
                "在下载选项中重新选择来源封面，或恢复最佳封面后重试。",
            ),
            Self::SourceCoverMissing => (
                "来源没有可保存的封面",
                "可以打开来源页确认图片是否仍可用，或调整本次下载内容。",
            ),
            Self::BrowserCookies => (
                "读取登录状态失败",
                "检查浏览器权限和登录配置，或在设置 → 网络与登录中选择有效的 Cookies 文件。",
            ),
            Self::Proxy => (
                "代理连接失败",
                "检查设置 → 网络与登录中的代理是否可用和是否匹配此网站。",
            ),
            Self::Access => (
                "网站拒绝访问",
                "先在浏览器确认可以打开并播放此媒体，再检查登录和代理。",
            ),
            Self::Throttle => (
                "网站限制请求频率",
                "请稍后用同一网络在浏览器打开原链接。如遇安全验证，完成后在设置 → 网络与登录选择该浏览器或导入 Cookies 文件。批量下载可降低同时下载任务数。",
            ),
            Self::Timeout => (
                "连接超时",
                "检查网络和代理。若此网站可以在浏览器播放，可稍后重试。",
            ),
            Self::Network => (
                "网络连接失败",
                "确认设备联网，并检查设置 → 网络与登录中的代理和浏览器访问情况。",
            ),
            Self::Fragment => (
                "媒体分片不可用",
                "确认来源可以播放。对于 HLS 点播，可选择「调整选项后重试」，在「下载网络」切换下载器或调整缺失分片策略。",
            ),
            Self::HlsSplit => (
                "无法使用原生下载器精确分段",
                "选择「调整选项后重试」，在「HLS 分段」恢复整条下载。",
            ),
            Self::HlsAlignment => (
                "分段的视频和音频时间范围无法对齐",
                "选择「调整选项后重试」，尝试仅导出音频或恢复整条下载。",
            ),
            Self::HlsSection => (
                "所选 HLS 分段不可用",
                "选择「调整选项后重试」，重新识别清单后选择可用分段。",
            ),
            Self::BatchMerge => (
                "本地合并失败",
                "检查来源成品能否打开，并核对保存位置与剩余空间。快速 MKV 对轨道有兼容要求，可改用兼容 MP4 创建合并任务。",
            ),
            Self::Region => (
                "网站限制了播放地区",
                "在浏览器确认当前网络是否支持播放此内容。",
            ),
            Self::Unavailable => (
                "媒体暂时不可用",
                "确认原链接仍存在，且当前账号有权播放，然后重新解析链接。",
            ),
            Self::Unsupported => (
                "下载组件无法识别此链接",
                "使用媒体详情页的链接重新解析，并在设置中检查下载组件更新。",
            ),
            Self::Drm => ("媒体受到数字版权保护", "检查来源是否提供官方的下载选项。"),
            Self::Format => (
                "所选格式不可用",
                "重新解析链接，选择可用轨道或关闭手动格式选择后重试。",
            ),
            Self::AudioLanguage => (
                crate::model::audio_preference::UNAVAILABLE,
                "选择「调整选项后重试」，核对来源音轨的语言或声道数，或将无匹配时的行为改为自动选轨。",
            ),
            Self::VideoCodec => (
                crate::model::VIDEO_CODEC_UNAVAILABLE,
                "选择「调整选项后重试」，核对可用视频轨道和画质上限，或允许无匹配时自动选择其他编码。",
            ),
            Self::VideoCodecAndAudioLanguage => (
                crate::model::VIDEO_AND_AUDIO_UNAVAILABLE,
                "选择「调整选项后重试」，核对源视频编码和音轨偏好，可允许其中一项无匹配时自动选择。",
            ),
            Self::VideoPicture => (
                crate::model::video_picture::UNAVAILABLE,
                "选择「调整选项后重试」，核对动态范围和帧率，或允许自动选择其他轨道。",
            ),
            Self::VideoPictureCombined => (
                crate::model::video_picture::COMBINED_UNAVAILABLE,
                "选择「调整选项后重试」，核对画面规格、编码和音轨偏好，或将其中一项改为自动选择。",
            ),
            Self::VideoQuality => (
                crate::model::video_picture::QUALITY_CAP_UNAVAILABLE,
                "可以核对最高可用画质，或调整选项并提高上限后重试。",
            ),
            Self::Subtitle => (
                "没有找到所选字幕",
                "重新解析链接，检查所选语言和字幕类型。需要时可启用本地转写。",
            ),
            Self::ChapterMissing => (
                "来源没有提供可保存的章节时间",
                "可打开原网页核对章节，或调整选项后保存其他素材。",
            ),
            Self::ChapterTimesMissing => (
                "来源章节缺少结束时间",
                "调整选项后，可以保存 TXT 时间戳或 CSV 时间表。",
            ),
            Self::Runtime => (
                "下载组件或运行环境异常",
                "在设置中检查 yt-dlp、FFmpeg、ffprobe 和 Deno 的状态。",
            ),
            Self::Transcription => (
                "本地转写失败",
                "检查「语音转写」是否已启用，并确认源文件包含音轨。",
            ),
            Self::Live => (
                "直播录制失败",
                "确认直播正在播放并且地址仍有效，再重新解析或添加录制任务。",
            ),
            Self::LiveSourceUnavailable => (
                "直播未开播或已转为回放",
                "重新解析原链接。开播后可继续录制，回放可用后可下载成品。",
            ),
            Self::LiveLimitUnsupported => (
                "所选直播轨道不支持限时录制",
                "选择「调整选项后重试」，改用其他轨道，或将录制时长设为不限制。",
            ),
            Self::Storage => (
                "保存位置无法写入",
                "检查磁盘和写入权限，或更换保存位置后重试。可以迁移仍能读取的暂存文件。",
            ),
            Self::Output => (
                "未生成所选成品",
                "重新解析来源，确认它提供所需的视频、音频或字幕，再检查导出设置。",
            ),
            Self::Processing => (
                "成品处理失败",
                "在设置中检查 FFmpeg 和 ffprobe。可尝试调整导出格式后重新加入队列。",
            ),
            Self::ProResColor => (
                crate::editing_video::PRORES_COLOR,
                "选择「调整选项后重试」，改为「随来源」以保留原有颜色与透明信息。",
            ),
            Self::Http => (
                "网站返回请求错误",
                "在浏览器确认原链接可用，必要时检查代理或稍后重试。",
            ),
            Self::Unknown => (
                "下载失败",
                "先确认原链接可播放，并在设置中检查下载组件。仍失败时可复制诊断记录。",
            ),
        }
    }
}

// First match wins when an error contains more than one symptom.
const MESSAGE_CATEGORIES: &[(IssueKind, &[&str])] = &[
    (
        IssueKind::SourceCoverMissing,
        &[crate::source_cover::MISSING],
    ),
    (
        IssueKind::SourceCover,
        &[
            crate::source_cover::UNAVAILABLE,
            crate::source_cover::WRITE_FAILED,
        ],
    ),
    (
        IssueKind::RemovalWholeVideo,
        &[crate::segment_removal::WHOLE_VIDEO],
    ),
    (
        IssueKind::RemovalSourceTime,
        &[
            crate::segment_removal::MISSING_DURATION,
            "移除时间超过了来源视频时长",
            "移除片段适用于点播视频",
        ],
    ),
    (
        IssueKind::RemovalFailed,
        &["未通过移除片段的时长校验", "未完成预定的片段移除"],
    ),
    (
        IssueKind::ChapterMissing,
        &[crate::chapter_export::NO_SOURCE_CHAPTERS],
    ),
    (IssueKind::ChapterTimesMissing, &["有章节缺少结束时间"]),
    (IssueKind::ProResColor, &["需要无透明通道的 sdr 视频"]),
    (
        IssueKind::VideoPicture,
        &[crate::model::video_picture::UNAVAILABLE],
    ),
    (
        IssueKind::VideoPictureCombined,
        &[crate::model::video_picture::COMBINED_UNAVAILABLE],
    ),
    (
        IssueKind::VideoCodec,
        &[crate::model::VIDEO_CODEC_UNAVAILABLE],
    ),
    (
        IssueKind::VideoCodecAndAudioLanguage,
        &[
            crate::model::VIDEO_AND_AUDIO_UNAVAILABLE,
            "未找到同时符合视频编码和音轨语言偏好的可用格式",
        ],
    ),
    (
        IssueKind::AudioLanguage,
        &[
            crate::model::audio_preference::UNAVAILABLE,
            "未找到符合音轨语言偏好的可用格式",
        ],
    ),
    (
        IssueKind::Region,
        &[
            "unavailable in your country",
            "not available in your country",
            "not available in your region",
            "geo-restricted",
            "geo restricted",
            "地区限制",
            "播放地区",
        ],
    ),
    (
        IssueKind::Drm,
        &[
            "drm protected",
            "drm protection",
            "protected by drm",
            "数字版权保护",
        ],
    ),
    (
        IssueKind::BrowserCookies,
        &[
            "cookie database",
            "decrypt cookies",
            "cookies export",
            "读取浏览器登录状态",
            "读取登录状态",
            "所选的 cookies 文件",
            "纯文本 cookies 文件",
            "cookies 文本",
            "cookies 临时副本",
            "本机的 cookies 文件",
            "浏览器配置文件夹名称",
        ],
    ),
    (
        IssueKind::Proxy,
        &[
            "proxy error",
            "proxyerror",
            "proxy connection",
            "代理连接",
            "代理地址",
        ],
    ),
    (
        IssueKind::Login,
        &[
            "sign in",
            "log in",
            "login required",
            "need to login",
            "authentication required",
            "fresh cookies",
            "要求登录",
            "cookies-from-browser",
            "账号文件（.netrc）",
            "failed to parse .netrc:",
        ],
    ),
    (
        IssueKind::Throttle,
        &["too many requests", "rate limit", "限制请求频率"],
    ),
    (
        IssueKind::Timeout,
        &["timed out", "timeout", "连接超时", "解析超时"],
    ),
    (
        IssueKind::VideoQuality,
        &[crate::model::video_picture::QUALITY_CAP_UNAVAILABLE],
    ),
    (
        IssueKind::Format,
        &[
            "requested format is not available",
            "no video formats",
            "unsupported format",
            "所选格式不可用",
        ],
    ),
    (
        IssueKind::Fragment,
        &["not found, unable to continue", "媒体分片不可用"],
    ),
    (IssueKind::HlsSplit, &["无法使用原生下载器精确分段"]),
    (
        IssueKind::HlsAlignment,
        &["hls 分段的视频和音频时间范围无法对齐"],
    ),
    (
        IssueKind::HlsSection,
        &[
            "hls 分段没有可保存的媒体",
            "成品分段与所选分段不同",
            "所选 hls 分段的成品文件名发生冲突",
        ],
    ),
    (IssueKind::BatchMerge, &["本地合并失败"]),
    (
        IssueKind::Unsupported,
        &[
            "unsupported url",
            "no suitable extractor",
            "无法识别此链接",
            "没有识别到可下载的媒体",
        ],
    ),
    (
        IssueKind::Unavailable,
        &[
            "private video",
            "video unavailable",
            "video is unavailable",
            "has been removed",
            "members-only",
            "members only",
            "媒体暂时不可用",
        ],
    ),
    (
        IssueKind::Access,
        &["forbidden", "access denied", "拒绝访问"],
    ),
    (
        IssueKind::Network,
        &[
            "connection refused",
            "connection reset",
            "remote disconnected",
            "name resolution",
            "network is unreachable",
            "failed to resolve",
            "certificate verify failed",
            "unable to download webpage",
            "网络连接失败",
        ],
    ),
    (
        IssueKind::Storage,
        &[
            "no space left",
            "disk full",
            "read-only file system",
            "permission denied",
            "无法创建下载目录",
            "无法保存成品",
            "成品文件夹已被占用",
            "成品文件夹反复被占用",
            "不支持按标题安全保存",
            "保存位置无法写入",
        ],
    ),
    (
        IssueKind::Transcription,
        &[
            "whisper",
            "本地转写",
            "转写字幕",
            "转写临时",
            "启用语音转写",
        ],
    ),
    (
        IssueKind::Subtitle,
        &[
            "no subtitles",
            "requested subtitles",
            "no available subtitles",
            "没有可用的所选字幕",
            "没有找到所选字幕",
        ],
    ),
    (
        IssueKind::LiveSourceUnavailable,
        &["来源当前未开播或已转为回放"],
    ),
    (
        IssueKind::LiveLimitUnsupported,
        &["所选直播轨道不支持限时录制"],
    ),
    (
        IssueKind::Live,
        &[
            "live event will begin",
            "live stream is offline",
            "直播录制",
            "录制程序",
            "录制结束指令",
        ],
    ),
    (
        IssueKind::Runtime,
        &[
            "ffmpeg not found",
            "ffprobe not found",
            "未找到 yt-dlp",
            "javascript runtime",
            "无法启动下载",
            "下载组件或运行环境异常",
            "需要 ffmpeg",
            "需要 ffprobe",
            "找不到 ffmpeg",
        ],
    ),
    (
        IssueKind::Output,
        &[
            "未生成所选成品",
            "未找到所选格式的视频文件",
            "成品文件",
            "没有可保存的素材",
        ],
    ),
    (
        IssueKind::Processing,
        &[
            "postprocessing",
            "post-processing",
            "ffmpeg exited",
            "成品处理",
            "无法转换 prores mov",
            "prores mov 校验失败",
            "封面转换",
            "字幕转换",
            "纯文本字幕",
        ],
    ),
];

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Issue {
    kind: IssueKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    http_status: Option<u16>,
}

impl Issue {
    fn permits_network_retry(self) -> bool {
        matches!(
            self.kind,
            IssueKind::Http | IssueKind::Network | IssueKind::Timeout | IssueKind::Unknown
        )
    }

    fn retryable_http_failure(self) -> Option<crate::network_retry::Reason> {
        use crate::network_retry::Reason;
        if !self.permits_network_retry() {
            return None;
        }
        match self.http_status {
            Some(408) => Some(Reason::Timeout),
            Some(502..=504) => Some(Reason::ServiceUnavailable),
            _ => None,
        }
    }

    fn from_message(message: &str) -> Self {
        use IssueKind::*;

        // Persist only closed categories and HTTP status numbers. Component text may echo
        // request credentials, an entire header dump, or paths that are impossible to enumerate.
        let text = message
            .chars()
            .take(4096)
            .collect::<String>()
            .to_ascii_lowercase();
        let http_status = HTTP_STATUS
            .captures(&text)
            .and_then(|capture| capture[2].parse().ok());
        let category = (crate::video_password::needs_password(&text)
            || crate::video_password::hint(&text).is_some())
        .then_some(VideoPassword)
        .or_else(|| {
            MESSAGE_CATEGORIES.iter().find_map(|(kind, phrases)| {
                phrases
                    .iter()
                    .any(|phrase| text.contains(phrase))
                    .then_some(*kind)
            })
        });
        let kind = match (category, http_status) {
            (
                Some(
                    kind @ (Region | Drm | BrowserCookies | Proxy | Login | VideoPassword
                    | Throttle | Timeout),
                ),
                _,
            ) => kind,
            (_, Some(401)) => Login,
            (_, Some(403)) => Access,
            (_, Some(404 | 410 | 451)) => Unavailable,
            (_, Some(407)) => Proxy,
            (_, Some(408 | 504)) => Timeout,
            (_, Some(429)) => Throttle,
            (_, Some(_)) => Http,
            (kind, None) => kind.unwrap_or(Unknown),
        };
        Self { kind, http_status }
    }

    fn summary(self) -> String {
        let (label, _) = self.kind.advice();
        match self.http_status {
            Some(status @ 400..=599) => format!("{label}（HTTP {status}）"),
            _ => label.to_owned(),
        }
    }
}

pub(crate) fn website_recovery(message: &str) -> Option<WebsiteRecovery> {
    Issue::from_message(message).kind.website_recovery()
}

pub(crate) fn website_recovery_hint(message: &str) -> Option<&'static str> {
    Some(match Issue::from_message(message).kind {
        IssueKind::Login => "网站要求登录。请选择能在浏览器播放此内容的账号。",
        IssueKind::BrowserCookies => {
            "无法读取浏览器登录状态。请检查浏览器权限、配置名称，或改用 Cookies 文件。"
        }
        IssueKind::Proxy => "代理连接失败。请核对此网站的连接方式和代理地址。",
        IssueKind::Timeout => "连接超时。请检查网络与代理设置。",
        IssueKind::Network => "网络连接失败。请确认设备联网，再核对此网站的连接方式。",
        _ => return None,
    })
}

pub(crate) fn network_retry_reason(message: &str) -> Option<crate::network_retry::Reason> {
    use crate::network_retry::Reason;

    let issue = Issue::from_message(message);
    if !issue.permits_network_retry() {
        return None;
    }
    if issue.http_status.is_some() {
        return issue.retryable_http_failure();
    }
    let text = message.to_ascii_lowercase();
    if text.contains("certificate") {
        return None;
    }
    if [
        "timed out",
        "readtimeout",
        "connecttimeout",
        "timeout while reading",
    ]
    .iter()
    .any(|reason| text.contains(reason))
    {
        return Some(Reason::Timeout);
    }
    [
        "connection reset",
        "connection aborted",
        "remote disconnected",
        "remotedisconnected",
        "remote end closed connection",
        "network is unreachable",
        "host is unreachable",
        "temporary failure in name resolution",
        "network connection was lost",
        "incompleteread",
    ]
    .iter()
    .any(|reason| text.contains(reason))
    .then_some(Reason::Connection)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiagnosticEvent {
    severity: Severity,
    issue: Issue,
}

impl DiagnosticEvent {
    pub fn from_component_line(line: &str) -> Option<Self> {
        let (severity, message) = if let Some(message) = line.strip_prefix("ERROR:") {
            (Severity::Error, message)
        } else {
            (Severity::Warning, line.strip_prefix("WARNING:")?)
        };
        Some(Self {
            severity,
            issue: Issue::from_message(message),
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum TraceEntry {
    Stage {
        stage: DiagnosticStage,
    },
    Notice {
        severity: Severity,
        issue: Issue,
        count: u16,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DiagnosticTrace {
    issue: Issue,
    entries: Vec<TraceEntry>,
    #[serde(
        default,
        rename = "retryableNetwork",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) retryable_network: Option<crate::network_retry::Reason>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FailureSummary {
    reason: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    storage_recovery: bool,
}

#[derive(Serialize)]
pub struct DiagnosticReport {
    summary: String,
    recovery: &'static str,
    events: Vec<String>,
    #[serde(rename = "loginSettings")]
    login_settings: bool,
    #[serde(rename = "networkSettings", skip_serializing_if = "std::ops::Not::not")]
    network_settings: bool,
    #[serde(
        rename = "passwordRequired",
        skip_serializing_if = "std::ops::Not::not"
    )]
    password_required: bool,
    #[serde(rename = "storageRecovery", skip_serializing_if = "std::ops::Not::not")]
    storage_recovery: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggestion: Option<RetrySuggestion>,
    #[serde(rename = "retryEdit", skip_serializing_if = "Option::is_none")]
    pub(crate) retry_edit: Option<RetryEdit>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum RetrySuggestion {
    AutomaticFormat,
    HighestAvailableQuality,
    AudioLanguageFallback,
    VideoCodecFallback,
    VideoPictureFallback,
    CodecAndAudioFallback,
    TrackFallback,
    WholeHls,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RetryChange {
    AutomaticFormat,
    RemoveQualityCap,
    AllowAudioFallback,
    AllowCodecFallback,
    AllowPictureFallback,
    WholeHls,
}

#[derive(Serialize)]
pub(crate) struct RetryEdit {
    pub(crate) options: DownloadOptions,
    pub(crate) changes: Vec<RetryChange>,
}

impl RetrySuggestion {
    fn for_issue(issue: IssueKind) -> Option<Self> {
        Some(match issue {
            IssueKind::Format => Self::AutomaticFormat,
            IssueKind::VideoQuality => Self::HighestAvailableQuality,
            IssueKind::AudioLanguage => Self::AudioLanguageFallback,
            IssueKind::VideoCodec => Self::VideoCodecFallback,
            IssueKind::VideoPicture => Self::VideoPictureFallback,
            IssueKind::VideoCodecAndAudioLanguage => Self::CodecAndAudioFallback,
            IssueKind::VideoPictureCombined => Self::TrackFallback,
            IssueKind::HlsSplit | IssueKind::HlsAlignment | IssueKind::HlsSection => Self::WholeHls,
            _ => return None,
        })
    }

    fn edit(self, mut options: DownloadOptions) -> Option<RetryEdit> {
        let manual = options.advanced.format_selector().is_some();
        let mut changes = Vec::new();
        match self {
            Self::AutomaticFormat if manual => {
                options.advanced.format_selector = None;
                options.advanced.audio_multistreams = false;
                options.advanced.video_multistreams = false;
                changes.push(RetryChange::AutomaticFormat);
            }
            Self::WholeHls if !options.hls_sections.is_empty() => {
                options.hls_sections.clear();
                changes.push(RetryChange::WholeHls);
            }
            Self::HighestAvailableQuality
                if !manual && options.wants_video() && options.quality.is_some() =>
            {
                options.quality = None;
                changes.push(RetryChange::RemoveQualityCap);
            }
            Self::AutomaticFormat | Self::HighestAvailableQuality | Self::WholeHls => return None,
            _ if manual => return None,
            _ => {
                if matches!(
                    self,
                    Self::AudioLanguageFallback | Self::CodecAndAudioFallback | Self::TrackFallback
                ) && options
                    .active_audio_preference()
                    .is_some_and(|preference| preference.fallback == Fallback::Required)
                {
                    options.audio_preference.fallback = Fallback::Automatic;
                    changes.push(RetryChange::AllowAudioFallback);
                }
                if matches!(
                    self,
                    Self::VideoCodecFallback | Self::CodecAndAudioFallback | Self::TrackFallback
                ) && options
                    .active_video_codec_preference()
                    .is_some_and(|preference| preference.required)
                {
                    if let Some(preference) = &mut options.video_codec_preference {
                        preference.required = false;
                    }
                    changes.push(RetryChange::AllowCodecFallback);
                }
                if matches!(self, Self::VideoPictureFallback | Self::TrackFallback)
                    && options
                        .active_video_picture_preference()
                        .is_some_and(|preference| preference.required)
                {
                    options.video_picture_preference.required = false;
                    changes.push(RetryChange::AllowPictureFallback);
                }
            }
        }
        (!changes.is_empty()).then_some(RetryEdit { options, changes })
    }
}

impl DiagnosticTrace {
    pub(crate) fn website_recovery(&self) -> Option<WebsiteRecovery> {
        self.issue.kind.website_recovery()
    }

    pub(crate) fn is_http_rate_limit(&self) -> bool {
        self.issue.http_status == Some(429)
    }

    pub fn legacy(message: &str) -> Self {
        Self {
            issue: Issue::from_message(message),
            entries: Vec::new(),
            retryable_network: None,
        }
    }

    pub(crate) fn retryable_http_failure(&self) -> Option<crate::network_retry::Reason> {
        let last_stage = self.entries.iter().rev().find_map(|entry| match entry {
            TraceEntry::Stage { stage } => Some(*stage),
            _ => None,
        });
        if matches!(
            last_stage,
            Some(DiagnosticStage::Processing | DiagnosticStage::Saving)
        ) {
            return None;
        }
        self.issue.retryable_http_failure()
    }

    pub fn summary(&self) -> String {
        self.issue.summary()
    }

    pub(crate) fn failure_summary(&self) -> FailureSummary {
        FailureSummary {
            reason: self.summary(),
            storage_recovery: self.issue.kind == IssueKind::Storage,
        }
    }

    pub(crate) fn retry_edit(&self, options: &DownloadOptions) -> Option<RetryEdit> {
        RetrySuggestion::for_issue(self.issue.kind)?.edit(options.clone())
    }

    pub(crate) fn recovery(&self) -> &'static str {
        self.issue.kind.advice().1
    }

    pub fn report(&self) -> DiagnosticReport {
        let mut events: Vec<_> = self
            .entries
            .iter()
            .map(|entry| match *entry {
                TraceEntry::Stage { stage } => format!("应用 · {}", stage.label()),
                TraceEntry::Notice {
                    severity,
                    issue,
                    count,
                } => {
                    let label = if severity == Severity::Error {
                        "错误"
                    } else {
                        "警告"
                    };
                    let summary = if issue.kind == IssueKind::Unknown {
                        "其他组件消息".into()
                    } else {
                        issue.summary()
                    };
                    let repeat = if count > 1 {
                        format!(" ×{count}")
                    } else {
                        String::new()
                    };
                    format!("yt-dlp · {label} · {summary}{repeat}")
                }
            })
            .collect();
        let failure = self.failure_summary();
        events.push(format!("应用 · 失败 · {}", failure.reason));
        let website_recovery = self.website_recovery();
        DiagnosticReport {
            summary: failure.reason,
            recovery: self.recovery(),
            events,
            login_settings: website_recovery == Some(WebsiteRecovery::Login),
            network_settings: website_recovery == Some(WebsiteRecovery::Network),
            password_required: self.issue.kind == IssueKind::VideoPassword,
            storage_recovery: failure.storage_recovery,
            suggestion: RetrySuggestion::for_issue(self.issue.kind),
            retry_edit: None,
        }
    }
}

pub struct TraceBuilder {
    entries: Vec<TraceEntry>,
}

impl Default for TraceBuilder {
    fn default() -> Self {
        Self {
            entries: vec![TraceEntry::Stage {
                stage: DiagnosticStage::Preparing,
            }],
        }
    }
}

impl TraceBuilder {
    pub fn enter(&mut self, stage: DiagnosticStage) {
        if !self
            .entries
            .iter()
            .any(|entry| matches!(entry, TraceEntry::Stage { stage: known } if *known == stage))
        {
            self.entries.push(TraceEntry::Stage { stage });
        }
    }

    pub fn record(&mut self, event: DiagnosticEvent) {
        if let Some(TraceEntry::Notice {
            severity,
            issue,
            count,
        }) = self.entries.last_mut()
        {
            if *severity == event.severity && *issue == event.issue {
                *count = count.saturating_add(1);
                return;
            }
        }
        let notices = self
            .entries
            .iter()
            .filter(|entry| matches!(entry, TraceEntry::Notice { .. }));
        if notices.count() >= MAX_NOTICES {
            let oldest_warning = self.entries.iter().position(|entry| {
                matches!(
                    entry,
                    TraceEntry::Notice {
                        severity: Severity::Warning,
                        ..
                    }
                )
            });
            let replace = oldest_warning.or_else(|| match event.severity {
                Severity::Warning => None,
                Severity::Error => self
                    .entries
                    .iter()
                    .position(|entry| matches!(entry, TraceEntry::Notice { .. })),
            });
            let Some(index) = replace else { return };
            self.entries.remove(index);
        }
        self.entries.push(TraceEntry::Notice {
            severity: event.severity,
            issue: event.issue,
            count: 1,
        });
    }

    pub fn failed(self, message: &str) -> DiagnosticTrace {
        let mut issue = Issue::from_message(message);
        if issue.kind == IssueKind::Unknown {
            if let Some(reported) = self.entries.iter().rev().find_map(|entry| match *entry {
                TraceEntry::Notice {
                    severity: Severity::Error,
                    issue,
                    ..
                } if issue.kind != IssueKind::Unknown => Some(issue),
                _ => None,
            }) {
                issue = reported;
            }
        }
        DiagnosticTrace {
            issue,
            entries: self.entries,
            retryable_network: None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_http_diagnostics_identify_only_transient_download_failures() {
        use super::{DiagnosticStage, DiagnosticTrace, TraceBuilder};
        use crate::network_retry::Reason;

        let legacy = serde_json::from_value::<DiagnosticTrace>(serde_json::json!({
            "issue": { "kind": "http", "httpStatus": 503 },
            "entries": []
        }))
        .unwrap();
        assert_eq!(legacy.retryable_network, None);
        assert_eq!(
            legacy.retryable_http_failure(),
            Some(Reason::ServiceUnavailable)
        );
        assert_eq!(
            DiagnosticTrace::legacy("HTTP Error 429").retryable_http_failure(),
            None
        );
        assert_eq!(
            DiagnosticTrace::legacy("HTTP Error 403").retryable_http_failure(),
            None
        );
        let mut saving = TraceBuilder::default();
        saving.enter(DiagnosticStage::Saving);
        assert_eq!(
            saving.failed("HTTP Error 503").retryable_http_failure(),
            None
        );
    }

    #[test]
    fn network_retry_only_handles_recognized_transient_failures() {
        use crate::network_retry::Reason;

        for (text, reason) in [
            (
                "Unable to download video data: HTTP Error 503",
                Reason::ServiceUnavailable,
            ),
            ("HTTP/1.1 504 Gateway Timeout", Reason::ServiceUnavailable),
            ("The read operation timed out", Reason::Timeout),
            ("ReadTimeout", Reason::Timeout),
            ("[Errno 54] Connection reset by peer", Reason::Connection),
            (
                "RemoteDisconnected('Remote end closed connection without response')",
                Reason::Connection,
            ),
        ] {
            assert_eq!(super::network_retry_reason(text), Some(reason), "{text}");
        }
        for text in [
            "HTTP Error 429: Too Many Requests",
            "HTTP Error 403: Forbidden",
            "HTTP Error 404: Not Found",
            "HTTP Error 500: Internal Server Error",
            "ProxyError: the connection timed out",
            "Sign in to confirm your account (timed out)",
            "Unable to download webpage: certificate verify failed",
            "No space left on device",
            "Requested format is not available",
            "Unable to download webpage: other error",
        ] {
            assert_eq!(super::network_retry_reason(text), None, "{text}");
        }
    }

    use super::*;

    #[test]
    fn component_diagnostics_classify_errors_without_preserving_sensitive_text() {
        let mut trace = TraceBuilder::default();
        trace.enter(DiagnosticStage::InvokingTool);
        let warning = DiagnosticEvent::from_component_line(
            "WARNING: could not copy Chrome cookie database: '/Users/test/Private Folder/secret-db'"
        ).unwrap();
        trace.record(warning);
        trace.record(warning);
        trace.record(DiagnosticEvent::from_component_line(
            "ERROR: HTTP Error 403 from https://user:password@example.com/private?key=secret-query#hidden-fragment Authorization: Bearer secret-token Cookie: session=secret-cookie C:\\Users\\Account\\cookies.txt"
        ).unwrap());
        assert!(
            DiagnosticEvent::from_component_line("[download] destination: /tmp/output").is_none()
        );

        let trace = trace.failed("component exited unexpectedly (other-raw-detail)");
        assert_eq!(trace.summary(), "网站拒绝访问（HTTP 403）");
        let stored = serde_json::to_string(&trace).unwrap();
        let report = serde_json::to_string(&trace.report()).unwrap();
        for output in [&stored, &report] {
            assert!(
                ![
                    "secret",
                    "example.com",
                    "Bearer",
                    "password",
                    "Private Folder",
                    "hidden-fragment",
                    "other-raw-detail"
                ]
                .iter()
                .any(|value| output.contains(value)),
                "{output}"
            );
        }
        assert!(report.contains("读取登录状态失败 ×2"));
        assert!(report.contains("启动下载组件"));
        assert!(report.contains("应用 · 失败"));
    }

    #[test]
    fn missing_fragment_advice_points_to_task_transfer_settings() {
        let trace = DiagnosticTrace::legacy("fragment 2 not found, unable to continue");
        let report = trace.report();
        assert_eq!(report.summary, "媒体分片不可用");
        assert!(report.recovery.contains("下载网络"));
        assert!(report.recovery.contains("切换下载器"));
    }

    #[test]
    fn missing_transcription_setup_points_to_the_transcription_page() {
        let report = DiagnosticTrace::legacy("请在「语音转写」中启用语音转写后重试。").report();
        assert_eq!(report.summary, "本地转写失败");
        assert!(report.recovery.contains("「语音转写」"));
    }

    #[test]
    fn actionable_failures_offer_only_their_matching_edit() {
        for (error, suggestion) in [
            ("Requested format is not available", "automaticFormat"),
            (
                crate::model::video_picture::QUALITY_CAP_UNAVAILABLE,
                "highestAvailableQuality",
            ),
            (
                crate::model::audio_preference::UNAVAILABLE,
                "audioLanguageFallback",
            ),
            (crate::model::VIDEO_CODEC_UNAVAILABLE, "videoCodecFallback"),
            (
                crate::model::video_picture::UNAVAILABLE,
                "videoPictureFallback",
            ),
            (
                crate::model::VIDEO_AND_AUDIO_UNAVAILABLE,
                "codecAndAudioFallback",
            ),
            (
                crate::model::video_picture::COMBINED_UNAVAILABLE,
                "trackFallback",
            ),
            ("无法使用原生下载器精确分段", "wholeHls"),
            ("HLS 分段的视频和音频时间范围无法对齐", "wholeHls"),
            ("所选 HLS 分段的成品文件名发生冲突", "wholeHls"),
        ] {
            let report = serde_json::to_value(DiagnosticTrace::legacy(error).report()).unwrap();
            assert_eq!(report["suggestion"], suggestion, "{error}");
        }
        let report =
            serde_json::to_value(DiagnosticTrace::legacy("HTTP Error 429").report()).unwrap();
        assert!(report.get("suggestion").is_none());
    }

    #[test]
    fn quality_retry_removes_only_an_active_automatic_cap() {
        use crate::model::QualityBasis;

        let trace = DiagnosticTrace::legacy(crate::model::video_picture::QUALITY_CAP_UNAVAILABLE);
        let mut options = DownloadOptions {
            quality: Some(1080),
            quality_basis: QualityBasis::ShortEdge,
            container: "mkv".into(),
            include_cover: true,
            ..DownloadOptions::default()
        };
        let edit = trace.retry_edit(&options).unwrap();
        assert_eq!(edit.changes, [RetryChange::RemoveQualityCap]);
        options.quality = None;
        assert_eq!(
            serde_json::to_value(edit.options).unwrap(),
            serde_json::to_value(&options).unwrap()
        );
        assert!(trace.retry_edit(&options).is_none());
        options.quality = Some(1080);
        options.advanced.format_selector = Some("b".into());
        assert!(trace.retry_edit(&options).is_none());
    }

    #[test]
    fn trace_keeps_app_stages_and_errors_when_warnings_are_capped() {
        let mut trace = TraceBuilder::default();
        for status in 400..420 {
            let level = if status == 401 { "ERROR" } else { "WARNING" };
            trace.record(
                DiagnosticEvent::from_component_line(&format!("{level}: HTTP status {status}"))
                    .unwrap(),
            );
        }
        trace.enter(DiagnosticStage::Saving);
        trace.enter(DiagnosticStage::Saving);
        let trace = trace.failed("无法保存成品。之前的原始错误不应出现");
        assert_eq!(trace.entries.len(), MAX_NOTICES + 2);
        assert_eq!(trace.summary(), "保存位置无法写入");
        assert!(trace
            .report()
            .events
            .iter()
            .any(|event| event.contains("HTTP 401")));
        assert_eq!(
            trace
                .report()
                .events
                .iter()
                .filter(|event| event.contains("保存成品"))
                .count(),
            1
        );
    }
}
