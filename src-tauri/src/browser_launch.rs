use serde::{Deserialize, Serialize};
use std::{path::PathBuf, process::Stdio};
use tokio::process::Command;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Browser {
    Chrome,
    Edge,
    Chromium,
}

impl Browser {
    fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Chromium => "Chromium",
        }
    }

    fn extension_guide(self) -> &'static str {
        match self {
            Self::Chrome | Self::Chromium => {
                "https://developer.chrome.com/docs/extensions/get-started/tutorial/hello-world?hl=zh-cn#load-unpacked"
            }
            Self::Edge => {
                "https://learn.microsoft.com/zh-cn/microsoft-edge/extensions/getting-started/extension-sideloading"
            }
        }
    }
}

fn command(executable: PathBuf, url: &str) -> Command {
    let mut command = Command::new(executable);
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn candidates() -> Vec<(Browser, PathBuf)> {
    use Browser::{Chrome, Chromium, Edge};
    let mut candidates = Vec::new();
    #[cfg(target_os = "macos")]
    for root in std::iter::once(PathBuf::from("/Applications"))
        .chain(std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications")))
    {
        for (browser, app) in [
            (Chrome, "Google Chrome"),
            (Edge, "Microsoft Edge"),
            (Chromium, "Chromium"),
        ] {
            candidates.push((
                browser,
                root.join(format!("{app}.app/Contents/MacOS/{app}")),
            ));
        }
    }
    #[cfg(windows)]
    for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
    {
        for (browser, path) in [
            (Chrome, r"Google\Chrome\Application\chrome.exe"),
            (Edge, r"Microsoft\Edge\Application\msedge.exe"),
        ] {
            candidates.push((browser, PathBuf::from(&root).join(path)));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path).filter(|directory| directory.is_absolute()) {
            for (browser, name) in [
                (Chrome, "google-chrome"),
                (Chromium, "chromium"),
                (Edge, "microsoft-edge"),
            ] {
                candidates.push((
                    browser,
                    directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
                ));
            }
        }
    }
    candidates
}

fn first_installed(
    candidates: impl IntoIterator<Item = (Browser, PathBuf)>,
    browser: Option<Browser>,
) -> Option<PathBuf> {
    candidates
        .into_iter()
        .find(|(candidate, path)| browser.is_none_or(|kind| *candidate == kind) && path.is_file())
        .map(|(_, path)| path)
}

pub(crate) fn installed() -> Vec<Browser> {
    let candidates = candidates();
    [Browser::Chrome, Browser::Edge, Browser::Chromium]
        .into_iter()
        .filter(|&browser| {
            candidates
                .iter()
                .any(|(candidate, path)| *candidate == browser && path.is_file())
        })
        .collect()
}

pub(crate) fn discover() -> Option<PathBuf> {
    first_installed(candidates(), None)
}

pub(crate) fn open_extension_guide(browser: Browser) -> Result<(), String> {
    open(browser, browser.extension_guide())
}

pub(crate) fn open(browser: Browser, url: &str) -> Result<(), String> {
    let executable = first_installed(candidates(), Some(browser))
        .ok_or_else(|| format!("找不到 {}。请检查浏览器安装位置。", browser.name()))?;
    let mut child = command(executable, url).spawn().map_err(|_| {
        format!(
            "无法打开 {}。请在该浏览器中手动打开此页面。",
            browser.name()
        )
    })?;
    tauri::async_runtime::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launches_the_official_guide_in_the_selected_browser() {
        let fixture = tempfile::tempdir().unwrap();
        let chrome = fixture.path().join("Google Chrome");
        let edge = fixture.path().join("Microsoft Edge.exe");
        std::fs::File::create(&chrome).unwrap();
        std::fs::File::create(&edge).unwrap();
        let candidates = || {
            [
                (Browser::Chromium, fixture.path().join("missing")),
                (Browser::Chrome, chrome.clone()),
                (Browser::Edge, edge.clone()),
            ]
        };
        assert_eq!(first_installed(candidates(), None), Some(chrome.clone()));
        for (browser, expected, host) in [
            (Browser::Chrome, &chrome, "developer.chrome.com"),
            (Browser::Edge, &edge, "learn.microsoft.com"),
        ] {
            let url = browser.extension_guide();
            let command = command(first_installed(candidates(), Some(browser)).unwrap(), url);
            assert_eq!(command.as_std().get_program(), expected.as_os_str());
            assert_eq!(command.as_std().get_args().collect::<Vec<_>>(), [url]);
            let parsed = crate::model::web_url(url).unwrap();
            assert_eq!(parsed.scheme(), "https");
            assert_eq!(parsed.host_str(), Some(host));
        }
        assert_eq!(first_installed(candidates(), Some(Browser::Chromium)), None);
    }
}
