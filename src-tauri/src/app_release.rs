use crate::{engine_update, queue::Queue};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tauri::{AppHandle, State};

const RELEASES_API: &str =
    "https://api.github.com/repos/shirenchuang/QuickDownload/releases?per_page=20";

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppRelease {
    version: String,
    prerelease: bool,
    newer: bool,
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

fn select_release(releases: Vec<GithubRelease>, current: &str) -> Result<AppRelease, String> {
    let current = version_key(current).ok_or("无法读取当前应用版本。")?;
    let (version, prerelease, key) = releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let version = release.tag_name.strip_prefix('v')?;
            Some((
                version.to_owned(),
                release.prerelease,
                version_key(version)?,
            ))
        })
        .max_by_key(|(_, _, key)| *key)
        .ok_or("GitHub 暂无可比较的已发布版本。")?;
    Ok(AppRelease {
        version,
        prerelease,
        newer: key > current,
    })
}

#[tauri::command]
pub async fn check_app_release(
    app: AppHandle,
    queue: State<'_, Queue>,
) -> Result<AppRelease, String> {
    let client = engine_update::client(&queue.settings().connection)?;
    let response = engine_update::checked_response(
        client
            .get(RELEASES_API)
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(12))
            .send()
            .await,
    )?;
    let body = engine_update::read_body(response, 2 * 1024 * 1024).await?;
    let releases = serde_json::from_slice(&body).map_err(|_| "无法读取 GitHub 发布记录。")?;
    select_release(releases, &app.package_info().version.to_string())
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
            select_release(fixture(), "0.9.8").unwrap(),
            AppRelease {
                version: "0.12.0".into(),
                prerelease: true,
                newer: true,
            }
        );
        assert!(!select_release(fixture(), "0.12.0").unwrap().newer);
        assert!(!select_release(fixture(), "0.12.1").unwrap().newer);
        assert!(select_release(Vec::new(), "0.12.0").is_err());
    }
}
