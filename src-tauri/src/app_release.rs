use crate::{engine_update, queue::Queue};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tauri::{AppHandle, State};

const GITHUB_API: &str = "https://api.github.com/repos/shirenchuang/QuickDownload";
const GITHUB_REPOSITORY: &str = "https://github.com/shirenchuang/QuickDownload";

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    target_commitish: String,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    state: String,
    size: u64,
}

#[derive(Deserialize)]
struct PreviewArtifacts {
    artifacts: Vec<PreviewArtifact>,
}

#[derive(Deserialize)]
struct PreviewArtifact {
    id: u64,
    name: String,
    expired: bool,
    size_in_bytes: u64,
    workflow_run: Option<ArtifactRun>,
}

#[derive(Deserialize)]
struct ArtifactRun {
    id: u64,
    head_sha: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppRelease {
    version: String,
    prerelease: bool,
    newer: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    installer: Option<AppInstaller>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct AppInstaller {
    platform: &'static str,
    url: String,
    preview_archive: bool,
}

#[derive(Clone, Copy)]
enum InstallerTarget {
    AppleSilicon,
    IntelMac,
    WindowsX64,
}

impl InstallerTarget {
    fn for_platform(os: &str, architecture: &str) -> Option<Self> {
        match (os, architecture) {
            ("macos", "aarch64") => Some(Self::AppleSilicon),
            ("macos", "x86_64") => Some(Self::IntelMac),
            ("windows", "x86_64") => Some(Self::WindowsX64),
            _ => None,
        }
    }

    fn platform(self) -> &'static str {
        match self {
            Self::AppleSilicon => "Apple Silicon Mac",
            Self::IntelMac => "Intel Mac",
            Self::WindowsX64 => "Windows x64",
        }
    }

    fn asset_name(self, version: &str) -> String {
        match self {
            Self::AppleSilicon => format!("QuickDownload-{version}-macOS-arm64.dmg"),
            Self::IntelMac => format!("QuickDownload-{version}-macOS-x64.dmg"),
            Self::WindowsX64 => format!("QuickDownload_{version}_x64-setup.exe"),
        }
    }

    fn artifact_name(self) -> &'static str {
        match self {
            Self::AppleSilicon => "QuickDownload-macos-arm64",
            Self::IntelMac => "QuickDownload-macos-x64",
            Self::WindowsX64 => "QuickDownload-windows-x64",
        }
    }

    fn release_asset(self, release: &GithubRelease, version: &str) -> Option<AppInstaller> {
        let name = self.asset_name(version);
        release
            .assets
            .iter()
            .any(|asset| asset.name == name && asset.state == "uploaded" && asset.size > 0)
            .then(|| AppInstaller {
                platform: self.platform(),
                url: format!(
                    "{GITHUB_REPOSITORY}/releases/download/{}/{name}",
                    release.tag_name
                ),
                preview_archive: false,
            })
    }

    fn preview_asset(
        self,
        artifacts: PreviewArtifacts,
        run: u64,
        commit: &str,
    ) -> Option<AppInstaller> {
        let artifact = artifacts.artifacts.into_iter().find(|artifact| {
            !artifact.expired
                && artifact.id != 0
                && artifact.size_in_bytes > 0
                && artifact.name == self.artifact_name()
                && artifact.workflow_run.as_ref().is_some_and(|source| {
                    source.id == run && source.head_sha.eq_ignore_ascii_case(commit)
                })
        })?;
        Some(AppInstaller {
            platform: self.platform(),
            url: format!(
                "{GITHUB_REPOSITORY}/actions/runs/{run}/artifacts/{}",
                artifact.id
            ),
            preview_archive: true,
        })
    }
}

fn preview_run(release: &GithubRelease) -> Option<u64> {
    if !release.prerelease
        || release.target_commitish.len() != 40
        || !release
            .target_commitish
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let (_, link) = release.body.as_deref()?.split_once("[三平台验证记录](")?;
    let (url, _) = link.split_once(')')?;
    let id = url
        .strip_prefix(GITHUB_REPOSITORY)?
        .strip_prefix("/actions/runs/")?;
    let run = id.parse::<u64>().ok()?;
    (run > 0 && run.to_string() == id).then_some(run)
}

fn version_key(version: &str) -> Option<[u64; 3]> {
    let (major, rest) = version.split_once('.')?;
    let (minor, patch) = rest.split_once('.')?;
    let key = [
        major.parse().ok()?,
        minor.parse().ok()?,
        patch.parse().ok()?,
    ];
    (version == format!("{}.{}.{}", key[0], key[1], key[2])).then_some(key)
}

fn select_release(
    releases: Vec<GithubRelease>,
    current: &str,
) -> Result<(AppRelease, GithubRelease), String> {
    let current = version_key(current).ok_or("无法读取当前应用版本。")?;
    let (key, release) = releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let key = version_key(release.tag_name.strip_prefix('v')?)?;
            Some((key, release))
        })
        .max_by_key(|(key, _)| *key)
        .ok_or("GitHub 暂无可比较的已发布版本。")?;
    Ok((
        AppRelease {
            version: release.tag_name[1..].to_owned(),
            prerelease: release.prerelease,
            newer: key > current,
            installer: None,
        },
        release,
    ))
}

async fn github_json<T: DeserializeOwned>(
    client: &reqwest::Client,
    path: &str,
    seconds: u64,
    limit: usize,
) -> Result<T, String> {
    let response = engine_update::checked_response(
        client
            .get(format!("{GITHUB_API}{path}"))
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(seconds))
            .send()
            .await,
    )?;
    let body = engine_update::read_body(response, limit).await?;
    serde_json::from_slice(&body).map_err(|_| "无法读取 GitHub 发布记录。".into())
}

#[tauri::command]
pub async fn check_app_release(
    app: AppHandle,
    queue: State<'_, Queue>,
) -> Result<AppRelease, String> {
    let client = engine_update::client(&queue.settings().connection)?;
    let releases = github_json(&client, "/releases?per_page=20", 12, 2 * 1024 * 1024).await?;
    let (mut update, release) = select_release(releases, &app.package_info().version.to_string())?;
    if !update.newer {
        return Ok(update);
    }
    let Some(target) = InstallerTarget::for_platform(std::env::consts::OS, std::env::consts::ARCH)
    else {
        return Ok(update);
    };
    update.installer = target.release_asset(&release, &update.version);
    if update.installer.is_none() {
        if let Some(run) = preview_run(&release) {
            let path = format!("/actions/runs/{run}/artifacts");
            if let Ok(artifacts) = github_json(&client, &path, 5, 128 * 1024).await {
                update.installer = target.preview_asset(artifacts, run, &release.target_commitish);
            }
        }
    }
    Ok(update)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<GithubRelease> {
        serde_json::from_str(
            r#"[
                {"tag_name":"v0.9.8","draft":false,"prerelease":false},
                {"tag_name":"v0.12.0","draft":false,"prerelease":true},
                {"tag_name":"v1.0.0","draft":true,"prerelease":false},
                {"tag_name":"docs","draft":false,"prerelease":false},
                {"tag_name":"v0.012.1","draft":false,"prerelease":false},
                {"tag_name":"v0.11.9","draft":false,"prerelease":false}
            ]"#,
        )
        .unwrap()
    }

    #[test]
    fn picks_the_highest_published_numeric_version_including_previews() {
        assert_eq!(
            select_release(fixture(), "0.9.8").unwrap().0,
            AppRelease {
                version: "0.12.0".into(),
                prerelease: true,
                newer: true,
                installer: None,
            }
        );
        assert!(!select_release(fixture(), "0.12.0").unwrap().0.newer);
        assert!(!select_release(fixture(), "0.12.1").unwrap().0.newer);
        assert!(select_release(Vec::new(), "0.12.0").is_err());
    }

    #[test]
    fn finds_only_the_exact_uploaded_release_installer_for_each_platform() {
        let release: GithubRelease = serde_json::from_str(
            r#"{
            "tag_name":"v0.12.0","draft":false,"prerelease":false,
            "assets":[
                {"name":"QuickDownload-0.12.0-macOS-arm64.dmg","state":"uploaded","size":100},
                {"name":"QuickDownload-0.12.0-macOS-x64.dmg","state":"uploaded","size":100},
                {"name":"QuickDownload_0.12.0_x64-setup.exe","state":"uploaded","size":100},
                {"name":"QuickDownload_0.11.0_x64-setup.exe","state":"uploaded","size":100},
                {"name":"QuickDownload_0.13.0_x64-setup.exe","state":"uploaded","size":0}
            ]
        }"#,
        )
        .unwrap();
        for (os, architecture, filename) in [
            ("macos", "aarch64", "QuickDownload-0.12.0-macOS-arm64.dmg"),
            ("macos", "x86_64", "QuickDownload-0.12.0-macOS-x64.dmg"),
            ("windows", "x86_64", "QuickDownload_0.12.0_x64-setup.exe"),
        ] {
            let target = InstallerTarget::for_platform(os, architecture).unwrap();
            let installer = target.release_asset(&release, "0.12.0").unwrap();
            assert_eq!(
                installer.url,
                format!("{GITHUB_REPOSITORY}/releases/download/v0.12.0/{filename}")
            );
            assert!(!installer.preview_archive);
        }
        let target = InstallerTarget::WindowsX64;
        assert!(target.release_asset(&release, "0.13.0").is_none());
        assert!(InstallerTarget::for_platform("linux", "x86_64").is_none());
    }

    #[test]
    fn finds_only_unexpired_preview_packages_from_the_published_build() {
        const COMMIT: &str = "1ed2e871c66990e85d77867c1623b9e0588fc6d7";
        let release = serde_json::json!({
            "tag_name": "v0.192.14", "draft": false, "prerelease": true,
            "target_commitish": COMMIT,
            "body": format!("下载试用。 [三平台验证记录]({GITHUB_REPOSITORY}/actions/runs/46196298803)")
        });
        let mut release: GithubRelease = serde_json::from_value(release).unwrap();
        let run = preview_run(&release).unwrap();
        assert_eq!(run, 46196298803);
        let platform = InstallerTarget::IntelMac;
        let payload = serde_json::json!({"artifacts": [
            {"id":11,"name":"QuickDownload-macos-arm64","expired":false,"size_in_bytes":100,
             "workflow_run":{"id":run,"head_sha":COMMIT}},
            {"id":12,"name":"QuickDownload-macos-x64","expired":true,"size_in_bytes":100,
             "workflow_run":{"id":run,"head_sha":COMMIT}},
            {"id":13,"name":"QuickDownload-macos-x64","expired":false,"size_in_bytes":100,
             "workflow_run":{"id":run,"head_sha":"different"}},
            {"id":14,"name":"QuickDownload-macos-x64","expired":false,"size_in_bytes":100,
             "workflow_run":{"id":run + 1,"head_sha":COMMIT}},
            {"id":15,"name":"QuickDownload-macos-x64","expired":false,"size_in_bytes":100,
             "workflow_run":{"id":run,"head_sha":COMMIT}}
        ]});
        let mut artifacts: PreviewArtifacts = serde_json::from_value(payload).unwrap();
        let intel = artifacts.artifacts.pop().unwrap();
        assert!(platform.preview_asset(artifacts, run, COMMIT).is_none());
        assert_eq!(
            platform.preview_asset(
                PreviewArtifacts {
                    artifacts: vec![intel]
                },
                run,
                COMMIT
            ),
            Some(AppInstaller {
                platform: "Intel Mac",
                url: format!("{GITHUB_REPOSITORY}/actions/runs/{run}/artifacts/15"),
                preview_archive: true,
            })
        );
        release.body = Some(format!(
            "[三平台验证记录]({GITHUB_REPOSITORY}.example/actions/runs/{run})"
        ));
        assert_eq!(preview_run(&release), None);
    }
}
