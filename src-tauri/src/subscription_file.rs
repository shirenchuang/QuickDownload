use crate::{
    model::DownloadOptions,
    portable_file,
    subscriptions::{
        destination::Destination, is_checked_item_key, NewSubscription, Subscription,
        SubscriptionRules, MAX_CHECKED_ITEMS, MAX_SUBSCRIPTIONS,
    },
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path, sync::Mutex};

const FORMAT: &str = "quickdownload-subscriptions";
const VERSION: u32 = 1;
const LABEL: &str = "订阅文件";
const MAX_BYTES: u64 = 24 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Recipe {
    name: String,
    url: String,
    interval_minutes: u32,
    options: DownloadOptions,
    rules: SubscriptionRules,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    folder_by_subscription: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkpoint: Option<Checkpoint>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Checkpoint {
    initialized: bool,
    item_keys: Vec<String>,
}

impl Recipe {
    fn from_subscription(subscription: &Subscription, include_checked: bool) -> Self {
        let checkpoint = (include_checked && !subscription.known_urls.is_empty()).then(|| {
            let mut seen = HashSet::new();
            Checkpoint {
                initialized: subscription.initialized,
                item_keys: subscription
                    .checked_keys()
                    .filter(|key| seen.insert(key.clone()))
                    .collect(),
            }
        });
        Self {
            name: subscription.name.clone(),
            url: subscription.url.clone(),
            interval_minutes: subscription.interval_minutes,
            options: subscription.options.clone(),
            rules: subscription.rules.clone(),
            folder_by_subscription: matches!(subscription.destination, Destination::BySubscription),
            checkpoint,
        }
    }

    fn into_subscription(self) -> Result<Subscription, String> {
        let mut subscription = Subscription::new(NewSubscription {
            name: self.name,
            url: self.url,
            interval_minutes: self.interval_minutes,
            download_existing: false,
            options: self.options,
            destination: if self.folder_by_subscription {
                Destination::BySubscription
            } else {
                Destination::Default
            },
            rules: self.rules,
        })?;
        subscription.enabled = false;
        if let Some(checkpoint) = self.checkpoint {
            let mut distinct = HashSet::new();
            if checkpoint.item_keys.len() > MAX_CHECKED_ITEMS
                || (checkpoint.initialized && checkpoint.item_keys.is_empty())
                || !checkpoint
                    .item_keys
                    .iter()
                    .all(|key| is_checked_item_key(key) && distinct.insert(key))
            {
                return Err("已检查条目的记录无效".into());
            }
            subscription.initialized = checkpoint.initialized;
            subscription.known_urls = checkpoint.item_keys;
        }
        Ok(subscription)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    format: String,
    version: u32,
    subscriptions: Vec<Recipe>,
}

pub(crate) fn encode(
    subscriptions: &[&Subscription],
    include_checked: bool,
) -> Result<Vec<u8>, String> {
    if !(1..=MAX_SUBSCRIPTIONS).contains(&subscriptions.len()) {
        return Err(format!("每个文件可导出 1 到 {MAX_SUBSCRIPTIONS} 个订阅"));
    }
    let bundle = Bundle {
        format: FORMAT.into(),
        version: VERSION,
        subscriptions: subscriptions
            .iter()
            .map(|item| Recipe::from_subscription(item, include_checked))
            .collect(),
    };
    let mut bytes =
        serde_json::to_vec(&bundle).map_err(|error| format!("无法生成订阅文件。{error}"))?;
    bytes.push(b'\n');
    portable_file::check_size(bytes.len() as u64, LABEL, MAX_BYTES)?;
    Ok(bytes)
}

pub(crate) fn read_import(path: &Path) -> Result<(String, Vec<Subscription>), String> {
    let bytes = portable_file::read_json(path, LABEL, MAX_BYTES)?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let bundle: Bundle = serde_json::from_slice(bytes)
        .map_err(|_| "无法读取订阅文件，请选择 QuickDownload 订阅 JSON")?;
    if bundle.format != FORMAT {
        return Err("请选择 QuickDownload 订阅 JSON 文件".into());
    }
    if bundle.version != VERSION {
        return Err(format!("当前应用不支持版本 {} 的订阅文件", bundle.version));
    }
    if !(1..=MAX_SUBSCRIPTIONS).contains(&bundle.subscriptions.len()) {
        return Err(format!("订阅文件需包含 1 到 {MAX_SUBSCRIPTIONS} 个订阅"));
    }
    let subscriptions = bundle
        .subscriptions
        .into_iter()
        .enumerate()
        .map(|(index, recipe)| {
            recipe
                .into_subscription()
                .map_err(|error| format!("第 {} 个订阅无效。{error}", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok((name, subscriptions))
}

#[derive(Default)]
pub(crate) struct StagedImport(Mutex<Option<(String, Vec<Subscription>)>>);

impl StagedImport {
    pub(crate) fn replace(&self, subscriptions: Vec<Subscription>) -> String {
        let token = uuid::Uuid::new_v4().to_string();
        *self.0.lock().expect("subscription import lock") = Some((token.clone(), subscriptions));
        token
    }

    pub(crate) fn confirm<T>(
        &self,
        token: &str,
        positions: &[usize],
        add: impl FnOnce(Vec<Subscription>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut pending = self.0.lock().expect("subscription import lock");
        let (_, subscriptions) = pending
            .as_ref()
            .filter(|(stored, _)| stored == token)
            .ok_or("订阅预览已失效，请重新打开文件")?;
        if positions.is_empty()
            || positions.windows(2).any(|pair| pair[0] >= pair[1])
            || positions
                .last()
                .is_some_and(|index| *index >= subscriptions.len())
        {
            return Err("请选择有效的订阅条目".into());
        }
        let selected = positions
            .iter()
            .map(|&index| subscriptions[index].clone())
            .collect();
        let result = add(selected)?;
        *pending = None;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Mode, smoke::options, subscriptions::checked_item_key};
    use serde_json::{json, Value};
    use std::fs;

    #[test]
    fn subscription_files_keep_only_hashed_checkpoints_and_stage_selected_sources() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("来源订阅.JSON");
        let mut source = Subscription::new(NewSubscription {
            destination: Default::default(),
            name: "资料订阅".into(),
            url: "https://example.test/feed.rss".into(),
            interval_minutes: 180,
            download_existing: true,
            options: options(Mode::Audio),
            rules: SubscriptionRules {
                include_titles: "访谈".into(),
                description_contains: Some("完整课程".into()),
                description_excludes: Some("预告".into()),
                ..Default::default()
            },
        })
        .unwrap();
        let known = "https://other.test/media.m3u8?token=temporary\n2";
        source.known_urls.push(known.into());
        source.initialized = true;
        source.last_checked_at = Some(1234);
        source.error = Some("private diagnostics".into());
        let bytes = encode(&[&source], true).unwrap();
        let json_text = std::str::from_utf8(&bytes).unwrap();
        assert!(![
            "other.test",
            "temporary",
            "private diagnostics",
            "lastCheckedAt",
            "downloadExisting"
        ]
        .iter()
        .any(|value| json_text.contains(value)));
        portable_file::write_json(&path, &bytes, LABEL).unwrap();
        let (name, imported) = read_import(&path).unwrap();
        assert_eq!(name, "来源订阅.JSON");
        assert_eq!(imported[0].known_urls, [checked_item_key(known)]);
        assert!(imported[0].initialized);
        assert!(!imported[0].enabled);
        assert!(!imported[0].download_existing);
        assert!(imported[0].last_checked_at.is_none());
        assert_eq!(imported[0].rules.include_titles, "访谈");
        assert_eq!(
            imported[0].rules.description_contains.as_deref(),
            Some("完整课程")
        );
        assert_eq!(
            imported[0].rules.description_excludes.as_deref(),
            Some("预告")
        );
        assert_eq!(imported[0].interval_minutes, 180);
        assert_eq!(imported[0].options.mode, Mode::Audio);

        let state = StagedImport::default();
        let old = state.replace(imported.clone());
        let token = state.replace(imported);
        let select = |items: Vec<Subscription>| Ok(items[0].name.clone());
        assert!(state.confirm(&old, &[0], select).is_err());
        assert!(state.confirm(&token, &[0, 0], select).is_err());
        assert!(state.confirm(&token, &[1], select).is_err());
        assert_eq!(state.confirm(&token, &[0], select).unwrap(), "资料订阅");
        assert!(state.confirm(&token, &[0], select).is_err());

        portable_file::write_json(&path, &encode(&[&source], false).unwrap(), LABEL).unwrap();
        let (_, config_only) = read_import(&path).unwrap();
        assert!(!config_only[0].initialized);
        assert!(!config_only[0].download_existing);
        assert!(config_only[0].known_urls.is_empty());

        let mut invalid: Value = serde_json::from_slice(&bytes).unwrap();
        let mut second = invalid["subscriptions"][0].clone();
        second["checkpoint"]["itemKeys"] = json!(["https://example.test/invalid"]);
        invalid["subscriptions"]
            .as_array_mut()
            .unwrap()
            .push(second);
        fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(read_import(&path).err().unwrap().contains("第 2 个订阅"));
    }
}
