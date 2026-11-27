use crate::{engine::safe_component, model::validate_selected_directory};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(crate) const UNAVAILABLE: &str = "订阅保存文件夹暂不可用。请连接磁盘或选择其他文件夹。";
pub(crate) const CHECK_AGAIN_SECONDS: u64 = 60;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Destination {
    #[default]
    Default,
    BySubscription,
    Custom {
        path: String,
    },
}

impl Destination {
    pub(super) fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }

    pub(crate) fn custom_path(&self) -> Option<&Path> {
        match self {
            Self::Custom { path } => Some(Path::new(path)),
            _ => None,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        self.custom_path()
            .map_or(Ok(()), validate_selected_directory)
    }

    pub(crate) fn check_availability(&self) -> Result<(), String> {
        self.validate().map_err(|_| UNAVAILABLE.into())
    }

    pub(crate) fn resolve(&self, default: &Path, name: &str, url: &str) -> Option<PathBuf> {
        match self {
            Self::Default => None,
            Self::BySubscription => {
                let name = safe_component(name);
                let key = super::checked_item_key(url);
                Some(
                    default
                        .join("来源订阅")
                        .join(format!("{name} [{}]", &key[..12])),
                )
            }
            Self::Custom { path } => Some(PathBuf::from(path)),
        }
    }
}
