use crate::model::web_url;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
};
use tokio::process::Command;

pub(crate) const REQUIRED: &str = "这个来源需要作品密码。";
pub(crate) const REJECTED: &str = "站点拒绝了作品密码。请核对后重新输入。";
const STORE_READ: &str = "无法读取保存的作品密码。请重新输入作品密码。";
const STORE_WRITE: &str = "无法保存作品密码。请检查系统凭据存储，或仅在本次运行中使用。";
const STORE_REMOVE: &str = "无法移除已保存的作品密码。请检查系统凭据存储。";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Status {
    None,
    Session,
    Remembered,
}

pub(crate) struct Passwords {
    markers: PathBuf,
    scope: String,
    session: Mutex<HashMap<String, String>>,
    updates: Mutex<()>,
}

impl Passwords {
    pub(crate) fn new(directory: &Path) -> Self {
        Self {
            markers: directory.join("video-passwords"),
            scope: hex::encode(Sha256::digest(directory.to_string_lossy().as_bytes())),
            session: Mutex::new(HashMap::new()),
            updates: Mutex::new(()),
        }
    }

    fn key(url: &str) -> Option<String> {
        if url.len() > 8192 || url.chars().any(char::is_control) {
            return None;
        }
        let mut url = web_url(url)?;
        if url
            .fragment()
            .is_some_and(|fragment| crate::clips::LinkTime::from_fragment(fragment).is_some())
        {
            url.set_fragment(None);
        }
        Some(hex::encode(Sha256::digest(url.as_str().as_bytes())))
    }

    pub(crate) fn status(&self, url: &str) -> Result<Status, String> {
        let key = Self::key(url).ok_or("作品链接无效。")?;
        let session = self.session.lock().map_err(|_| STORE_READ)?;
        Ok(if self.markers.join(&key).is_file() {
            Status::Remembered
        } else if session.contains_key(&key) {
            Status::Session
        } else {
            Status::None
        })
    }

    pub(crate) fn get(&self, url: &str) -> Result<Option<String>, String> {
        let Some(key) = Self::key(url) else {
            return Ok(None);
        };
        if let Some(password) = self
            .session
            .lock()
            .map_err(|_| STORE_READ)?
            .get(&key)
            .cloned()
        {
            return Ok(Some(password));
        }
        let marker = self.markers.join(&key);
        if !marker.is_file() {
            return Ok(None);
        }
        get_remembered(&self.account(&key))
    }

    pub(crate) fn set(
        &self,
        url: &str,
        password: Option<String>,
        remember: bool,
    ) -> Result<Status, String> {
        let key = Self::key(url).ok_or("作品链接无效。")?;
        let _update = self.updates.lock().map_err(|_| STORE_WRITE)?;
        let marker = self.markers.join(&key);
        let remembered = marker.is_file();
        let account = self.account(&key);
        if let Some(password) = &password {
            validate(password)?;
            if remember {
                fs::create_dir_all(&self.markers).map_err(|_| STORE_WRITE)?;
                save_remembered(&account, password)?;
                if !remembered
                    && fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&marker)
                        .is_err()
                {
                    let _ = delete_remembered(&account);
                    return Err(STORE_WRITE.into());
                }
            }
        }
        if remembered && (!remember || password.is_none()) {
            delete_remembered(&account)?;
            self.session.lock().map_err(|_| STORE_REMOVE)?.remove(&key);
            if let Err(error) = fs::remove_file(marker) {
                if error.kind() != ErrorKind::NotFound {
                    return Err(STORE_REMOVE.into());
                }
            }
        }
        let mut session = self.session.lock().map_err(|_| STORE_WRITE)?;
        if let Some(password) = password {
            session.insert(key, password);
            Ok(if remember {
                Status::Remembered
            } else {
                Status::Session
            })
        } else {
            session.remove(&key);
            Ok(Status::None)
        }
    }

    fn account(&self, key: &str) -> String {
        format!("{}:{key}", self.scope)
    }
}

fn validate(password: &str) -> Result<(), String> {
    if password.is_empty() || password.len() > 512 || password.chars().any(char::is_control) {
        return Err("请输入有效的作品密码，最多 512 字节。".into());
    }
    Ok(())
}

pub(crate) fn configure(command: &mut Command, password: &str) -> Result<(), String> {
    validate(password)?;
    let fail = |_| "无法将作品密码交给下载引擎。";
    let (reader, mut writer) = std::io::pipe().map_err(fail)?;
    // The length limit keeps this below the pipe buffer on both desktop platforms.
    // An equals sign also preserves values that begin with a dash.
    let quoted = password.replace('\'', "'\\''");
    write!(writer, "--video-password='{}'\n", quoted).map_err(fail)?;
    drop(writer);
    command
        .args(["--config-locations", "-"])
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::from(reader));
    Ok(())
}

pub(crate) fn hint(error: &str) -> Option<&'static str> {
    let text = error.to_ascii_lowercase();
    if [
        "wrong video password",
        "invalid video password",
        "incorrect video password",
        "invalid passcode",
        "incorrect passcode",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
        || (text.contains("[vimeo") && text.contains("wrong password"))
    {
        Some(REJECTED)
    } else if text.contains("--video-password") {
        Some(REQUIRED)
    } else {
        None
    }
}

pub(crate) fn needs_password(message: &str) -> bool {
    [REQUIRED, REJECTED, STORE_READ]
        .iter()
        .any(|hint| message.contains(hint))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
const SERVICE: &str = "QuickDownload video password";

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn get_remembered(account: &str) -> Result<Option<String>, String> {
    let entry = keyring::Entry::new(SERVICE, account).map_err(|_| STORE_READ)?;
    match entry.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(STORE_READ.into()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn get_remembered(_: &str) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn save_remembered(account: &str, password: &str) -> Result<(), String> {
    let entry = keyring::Entry::new(SERVICE, account).map_err(|_| STORE_WRITE)?;
    entry.set_password(password).map_err(|_| STORE_WRITE.into())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn save_remembered(_: &str, _: &str) -> Result<(), String> {
    Err("当前系统可在本次运行中使用作品密码。".into())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn delete_remembered(account: &str) -> Result<(), String> {
    let entry = keyring::Entry::new(SERVICE, account).map_err(|_| STORE_REMOVE)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(STORE_REMOVE.into()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn delete_remembered(_: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_password_stays_bound_to_one_link_and_expires_with_the_store() {
        let temporary = tempfile::tempdir().unwrap();
        let passwords = Passwords::new(temporary.path());
        let link = "https://example.test/watch?id=4";
        let timestamp = format!("{link}#t=11");
        assert_eq!(
            passwords
                .set(&timestamp, Some("fixture-only".into()), false)
                .unwrap(),
            Status::Session
        );
        assert_eq!(
            passwords.get(link).unwrap().as_deref(),
            Some("fixture-only")
        );
        assert!(passwords
            .get("https://example.test/watch?id=5")
            .unwrap()
            .is_none());
        assert!(passwords
            .get("https://elsewhere.test/watch?id=4")
            .unwrap()
            .is_none());
        assert!(Passwords::new(temporary.path())
            .get(link)
            .unwrap()
            .is_none());
        assert_eq!(passwords.set(link, None, false).unwrap(), Status::None);
        assert!(!passwords.markers.exists());
        assert!(passwords
            .set(link, Some("line\nbreak".into()), false)
            .is_err());
    }

    #[test]
    fn engine_arguments_exclude_the_password_and_classify_video_challenges() {
        let mut command = Command::new("yt-dlp");
        configure(&mut command, "-引号'\" \\ #").unwrap();
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            ["--config-locations", "-"]
        );
        assert_eq!(
            hint("This video is protected by a passcode, use the --video-password option"),
            Some(REQUIRED)
        );
        assert_eq!(hint("[vimeo] Wrong password"), Some(REJECTED));
        assert_eq!(hint("[account-site] Wrong password"), None);
    }
}
