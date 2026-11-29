use crate::{engine_update, queue::Queue};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::{future::Future, time::Duration};
use tauri::{AppHandle, State};

const GITHUB_API: &str = "https://api.github.com/repos/shirenchuang/QuickDownload";
const GITHUB_REPOSITORY: &str = "https://github.com/shirenchuang/QuickDownload";
const PREVIEW_INSTALLER_CHECKS: usize = 3;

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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    running_under_rosetta: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    changes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    installer: Option<AppInstaller>,
    #[serde(skip_serializing_if = "Option::is_none")]
    newer_preview_archive: Option<AppInstaller>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct AppInstaller {
    platform: &'static str,
    version: String,
    url: String,
    preview_archive: bool,
    bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallerTarget {
    AppleSilicon,
    IntelMac,
    WindowsX64,
}

impl InstallerTarget {
    fn for_platform(os: &str, architecture: &str, running_under_rosetta: bool) -> Option<Self> {
        match (os, architecture) {
            ("macos", "aarch64") => Some(Self::AppleSilicon),
            ("macos", "x86_64") if running_under_rosetta => Some(Self::AppleSilicon),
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
            .find(|asset| asset.name == name && asset.state == "uploaded" && asset.size > 0)
            .map(|asset| AppInstaller {
                platform: self.platform(),
                version: version.to_owned(),
                url: format!(
                    "{GITHUB_REPOSITORY}/releases/download/{}/{name}",
                    release.tag_name
                ),
                preview_archive: false,
                bytes: asset.size,
            })
    }

    fn preview_asset(
        self,
        artifacts: PreviewArtifacts,
        run: u64,
        commit: &str,
        version: &str,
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
            version: version.to_owned(),
            url: format!(
                "{GITHUB_REPOSITORY}/actions/runs/{run}/artifacts/{}",
                artifact.id
            ),
            preview_archive: true,
            bytes: artifact.size_in_bytes,
        })
    }
}

#[cfg(target_os = "macos")]
fn running_under_rosetta() -> bool {
    let mut translated: libc::c_int = 0;
    let mut size = std::mem::size_of_val(&translated);
    // This read-only query writes into a C int and reports the number of bytes returned.
    let result = unsafe {
        libc::sysctlbyname(
            c"sysctl.proc_translated".as_ptr(),
            std::ptr::from_mut(&mut translated).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    result == 0 && size == std::mem::size_of_val(&translated) && translated == 1
}

#[cfg(not(target_os = "macos"))]
fn running_under_rosetta() -> bool {
    false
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

fn changes(body: Option<&str>) -> Vec<String> {
    body.into_iter()
        .flat_map(str::lines)
        .map(str::trim)
        .skip_while(|line| *line != "## 这版改善了什么")
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("- "))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(5)
        .map(|line| {
            let mut characters = line.chars();
            let mut excerpt: String = characters.by_ref().take(200).collect();
            if characters.next().is_some() {
                excerpt.push('…');
            }
            excerpt
        })
        .collect()
}

fn select_release(
    releases: Vec<GithubRelease>,
    current: &str,
    running_under_rosetta: bool,
    allow_reinstall: bool,
) -> Result<(AppRelease, Vec<GithubRelease>), String> {
    let current = version_key(current).ok_or("无法读取当前应用版本。")?;
    let mut published = releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let key = version_key(release.tag_name.strip_prefix('v')?)?;
            Some((key, release))
        })
        .collect::<Vec<_>>();
    published.sort_unstable_by_key(|(key, _)| std::cmp::Reverse(*key));
    let (key, latest) = published.first().ok_or("GitHub 暂无可比较的已发布版本。")?;
    let update = AppRelease {
        version: latest.tag_name[1..].to_owned(),
        prerelease: latest.prerelease,
        newer: *key > current,
        running_under_rosetta,
        changes: changes(latest.body.as_deref()),
        installer: None,
        newer_preview_archive: None,
    };
    let newer = published
        .into_iter()
        .take_while(|(key, _)| {
            *key > current || ((running_under_rosetta || allow_reinstall) && *key == current)
        })
        .map(|(_, release)| release)
        .collect();
    Ok((update, newer))
}

async fn available_installers<F, Lookup>(
    releases: &[GithubRelease],
    target: InstallerTarget,
    mut lookup: Lookup,
) -> (Option<AppInstaller>, Option<AppInstaller>)
where
    F: Future<Output = Result<Option<PreviewArtifacts>, String>>,
    Lookup: FnMut(u64) -> F,
{
    let direct = releases.iter().enumerate().find_map(|(index, release)| {
        target
            .release_asset(release, &release.tag_name[1..])
            .map(|installer| (index, installer))
    });
    let newer = direct.as_ref().map_or(releases.len(), |(index, _)| *index);
    let mut archive = None;
    for (release, run) in releases[..newer]
        .iter()
        .filter_map(|release| preview_run(release).map(|run| (release, run)))
        .take(PREVIEW_INSTALLER_CHECKS)
    {
        match lookup(run).await {
            Ok(Some(artifacts)) => {
                archive = target.preview_asset(
                    artifacts,
                    run,
                    &release.target_commitish,
                    &release.tag_name[1..],
                );
                if archive.is_some() {
                    break;
                }
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
    match direct {
        Some((_, installer)) => (Some(installer), archive),
        None => (archive, None),
    }
}

async fn github_json<T: DeserializeOwned>(
    client: &reqwest::Client,
    path: &str,
    seconds: u64,
    limit: usize,
) -> Result<Option<T>, String> {
    let response = client
        .get(format!("{GITHUB_API}{path}"))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(seconds))
        .send()
        .await;
    if response
        .as_ref()
        .is_ok_and(|response| response.status() == reqwest::StatusCode::NOT_FOUND)
    {
        return Ok(None);
    }
    let response = engine_update::checked_response(response)?;
    let body = engine_update::read_body(response, limit).await?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|_| "无法读取 GitHub 发布记录。".into())
}

async fn lookup_preview(
    client: &reqwest::Client,
    run: u64,
    deadline: tokio::time::Instant,
) -> Result<Option<PreviewArtifacts>, String> {
    let path = format!("/actions/runs/{run}/artifacts");
    tokio::time::timeout_at(deadline, github_json(client, &path, 5, 128 * 1024))
        .await
        .map_err(|_| "核对预览安装包超时。")?
}

#[tauri::command]
pub async fn check_app_release(
    app: AppHandle,
    queue: State<'_, Queue>,
    allow_reinstall: Option<bool>,
) -> Result<AppRelease, String> {
    let client = engine_update::client(&queue.settings().connection)?;
    let releases = github_json(&client, "/releases?per_page=20", 12, 2 * 1024 * 1024)
        .await?
        .ok_or("找不到 QuickDownload 的发布记录。")?;
    let translated = running_under_rosetta();
    let (mut update, candidates) = select_release(
        releases,
        &app.package_info().version.to_string(),
        translated,
        allow_reinstall.unwrap_or_default(),
    )?;
    let Some(target) =
        InstallerTarget::for_platform(std::env::consts::OS, std::env::consts::ARCH, translated)
    else {
        return Ok(update);
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    (update.installer, update.newer_preview_archive) =
        available_installers(&candidates, target, |run| {
            lookup_preview(&client, run, deadline)
        })
        .await;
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
            select_release(fixture(), "0.9.8", false, false).unwrap().0,
            AppRelease {
                version: "0.12.0".into(),
                prerelease: true,
                newer: true,
                running_under_rosetta: false,
                changes: vec![],
                installer: None,
                newer_preview_archive: None,
            }
        );
        assert!(
            !select_release(fixture(), "0.12.0", false, false)
                .unwrap()
                .0
                .newer
        );
        assert!(
            !select_release(fixture(), "0.12.1", false, false)
                .unwrap()
                .0
                .newer
        );
        assert!(select_release(Vec::new(), "0.12.0", false, false).is_err());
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
            let target = InstallerTarget::for_platform(os, architecture, false).unwrap();
            let installer = target.release_asset(&release, "0.12.0").unwrap();
            assert_eq!(
                installer.url,
                format!("{GITHUB_REPOSITORY}/releases/download/v0.12.0/{filename}")
            );
            assert!(!installer.preview_archive);
            assert_eq!(installer.version, "0.12.0");
            assert_eq!(installer.bytes, 100);
        }
        let target = InstallerTarget::WindowsX64;
        assert!(target.release_asset(&release, "0.13.0").is_none());
        assert!(InstallerTarget::for_platform("linux", "x86_64", false).is_none());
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
        assert!(platform
            .preview_asset(artifacts, run, COMMIT, "0.192.14")
            .is_none());
        assert_eq!(
            platform.preview_asset(
                PreviewArtifacts {
                    artifacts: vec![intel]
                },
                run,
                COMMIT,
                "0.192.14"
            ),
            Some(AppInstaller {
                platform: "Intel Mac",
                version: "0.192.14".into(),
                url: format!("{GITHUB_REPOSITORY}/actions/runs/{run}/artifacts/15"),
                preview_archive: true,
                bytes: 100,
            })
        );
        release.body = Some(format!(
            "[三平台验证记录]({GITHUB_REPOSITORY}.example/actions/runs/{run})"
        ));
        assert_eq!(preview_run(&release), None);
    }

    const COMMIT: &str = "1ed2e871c66990e85d77867c1623b9e0588fc6d7";

    fn preview_release(patch: u64, run: u64) -> GithubRelease {
        serde_json::from_value(serde_json::json!({
            "tag_name": format!("v0.192.{patch}"), "draft": false, "prerelease": true,
            "target_commitish": COMMIT,
            "body": format!("## 这版改善了什么\n\n- 修复下载。\n\n## 下载试用\n- [安装包](example)\n[三平台验证记录]({GITHUB_REPOSITORY}/actions/runs/{run})")
        })).unwrap()
    }

    #[tokio::test]
    async fn checks_next_newer_preview_when_latest_installer_is_missing() {
        let (update, candidates) = select_release(
            vec![
                preview_release(29, 9),
                preview_release(31, 1),
                preview_release(30, 2),
            ],
            "0.192.29",
            false,
            false,
        )
        .unwrap();
        assert_eq!(update.version, "0.192.31");
        assert_eq!(update.changes, ["修复下载。"]);
        let mut calls = vec![];
        let (installer, newer_preview) =
            available_installers(&candidates, InstallerTarget::WindowsX64, |run| {
                calls.push(run);
                let artifacts = (run == 2).then_some(PreviewArtifacts {
                    artifacts: vec![PreviewArtifact {
                        id: 42,
                        name: "QuickDownload-windows-x64".into(),
                        expired: false,
                        size_in_bytes: 256,
                        workflow_run: Some(ArtifactRun {
                            id: run,
                            head_sha: COMMIT.to_owned(),
                        }),
                    }],
                });
                std::future::ready(Ok(artifacts))
            })
            .await;
        let installer = installer.unwrap();
        assert!(newer_preview.is_none());
        assert_eq!(calls, [1, 2]);
        assert_eq!(installer.version, "0.192.30");
        assert!(installer.url.ends_with("/actions/runs/2/artifacts/42"));
    }

    #[tokio::test]
    async fn continues_to_direct_assets_after_preview_errors_or_the_lookup_limit() {
        for error in [false, true] {
            let mut releases = (31..=35)
                .map(|patch| preview_release(patch, patch))
                .collect::<Vec<_>>();
            let mut stable = preview_release(30, 9);
            stable.prerelease = false;
            stable.assets.push(ReleaseAsset {
                name: "QuickDownload-0.192.30-macOS-arm64.dmg".into(),
                state: "uploaded".into(),
                size: 1024,
            });
            releases.push(stable);
            let (_, candidates) = select_release(releases, "0.192.29", false, false).unwrap();
            let mut calls = vec![];
            let (installer, newer_preview) =
                available_installers(&candidates, InstallerTarget::AppleSilicon, |run| {
                    calls.push(run);
                    std::future::ready(if error {
                        Err("transient error".to_owned())
                    } else {
                        Ok(None)
                    })
                })
                .await;
            let installer = installer.unwrap();
            assert!(newer_preview.is_none());
            assert_eq!(
                calls.len(),
                if error { 1 } else { PREVIEW_INSTALLER_CHECKS }
            );
            assert_eq!(installer.version, "0.192.30");
            assert!(!installer.preview_archive);
        }
        let (_, current) =
            select_release(vec![preview_release(30, 9)], "0.192.30", false, false).unwrap();
        assert!(current.is_empty());
    }

    #[tokio::test]
    async fn direct_installer_is_primary_and_only_newer_archives_are_checked() {
        for target in [
            InstallerTarget::AppleSilicon,
            InstallerTarget::IntelMac,
            InstallerTarget::WindowsX64,
        ] {
            let uploaded = |version: &str| ReleaseAsset {
                name: target.asset_name(version),
                state: "uploaded".into(),
                size: 1024,
            };
            let mut previous = preview_release(32, 32);
            previous.assets.push(uploaded("0.192.32"));
            let (_, mut candidates) = select_release(
                vec![preview_release(31, 31), previous, preview_release(33, 33)],
                "0.192.30",
                false,
                false,
            )
            .unwrap();
            let (installer, archive) = available_installers(&candidates, target, |run| {
                assert_eq!(run, 33);
                std::future::ready(Ok(Some(PreviewArtifacts {
                    artifacts: vec![PreviewArtifact {
                        id: 72,
                        name: target.artifact_name().into(),
                        expired: false,
                        size_in_bytes: 2048,
                        workflow_run: Some(ArtifactRun {
                            id: run,
                            head_sha: COMMIT.into(),
                        }),
                    }],
                })))
            })
            .await;
            let installer = installer.unwrap();
            let archive = archive.unwrap();
            assert_eq!(installer.version, "0.192.32");
            assert!(!installer.preview_archive);
            assert!(installer.url.ends_with(&target.asset_name("0.192.32")));
            assert_eq!(archive.version, "0.192.33");
            assert!(archive.preview_archive);

            candidates[0].assets.push(uploaded("0.192.33"));
            let (installer, archive) = available_installers(
                &candidates,
                target,
                |_| -> std::future::Ready<Result<_, _>> {
                    panic!("latest direct installer is available")
                },
            )
            .await;
            assert_eq!(installer.unwrap().version, "0.192.33");
            assert!(archive.is_none());
        }
    }

    #[tokio::test]
    async fn translated_mac_can_switch_to_the_same_version_of_the_native_app() {
        assert_eq!(
            InstallerTarget::for_platform("macos", "x86_64", false),
            Some(InstallerTarget::IntelMac)
        );
        let target = InstallerTarget::for_platform("macos", "x86_64", true).unwrap();
        assert_eq!(target, InstallerTarget::AppleSilicon);

        let mut current = preview_release(32, 32);
        for platform in [InstallerTarget::IntelMac, InstallerTarget::AppleSilicon] {
            current.assets.push(ReleaseAsset {
                name: platform.asset_name("0.192.32"),
                state: "uploaded".into(),
                size: 1024,
            });
        }
        let (release, candidates) = select_release(
            vec![preview_release(31, 31), current],
            "0.192.32",
            true,
            false,
        )
        .unwrap();
        assert!(!release.newer);
        assert!(release.running_under_rosetta);
        assert_eq!(candidates.len(), 1);
        let (installer, _) = available_installers(
            &candidates,
            target,
            |_| -> std::future::Ready<Result<_, _>> {
                panic!("same-version native installer is available")
            },
        )
        .await;
        assert!(installer
            .unwrap()
            .url
            .ends_with("/QuickDownload-0.192.32-macOS-arm64.dmg"));
        let (_, candidates) =
            select_release(vec![preview_release(31, 31)], "0.192.32", true, false).unwrap();
        assert!(candidates.is_empty());
    }

    #[tokio::test]
    async fn repairing_missing_tools_can_offer_the_installed_version() {
        for target in [
            InstallerTarget::AppleSilicon,
            InstallerTarget::IntelMac,
            InstallerTarget::WindowsX64,
        ] {
            let releases = || {
                let mut current = preview_release(32, 32);
                current.assets.push(ReleaseAsset {
                    name: target.asset_name("0.192.32"),
                    state: "uploaded".into(),
                    size: 1024,
                });
                vec![preview_release(31, 31), current]
            };
            let (_, normal) = select_release(releases(), "0.192.32", false, false).unwrap();
            assert!(normal.is_empty());
            let (release, repair) = select_release(releases(), "0.192.32", false, true).unwrap();
            assert!(!release.newer && !release.running_under_rosetta);
            assert_eq!(repair.len(), 1);
            let (installer, _) =
                available_installers(&repair, target, |_| std::future::ready(Ok(None))).await;
            assert_eq!(installer.unwrap().version, "0.192.32");
            let (_, repair) = select_release(releases(), "0.192.33", false, true).unwrap();
            assert!(repair.is_empty());
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn native_arm64_process_does_not_report_rosetta_translation() {
        assert!(!running_under_rosetta());
    }
}
