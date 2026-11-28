use crate::{
    automatic_transcription::SourceStamp, subtitle_translation,
    transcription::TranscriptionSettings,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_DRAFT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DRAFTS: usize = 32;
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(PartialEq, Eq)]
pub(super) struct Draft(PathBuf);

impl Draft {
    pub(super) fn for_source(
        data: &Path,
        source: &Path,
        index: usize,
        settings: &TranscriptionSettings,
    ) -> Option<Self> {
        let executable = Path::new(settings.executable.as_deref()?);
        let model = Path::new(settings.model.as_deref()?);
        let key = serde_json::to_vec(&(
            source.to_str()?,
            stamp(source)?,
            index,
            settings.language,
            executable.to_str()?,
            stamp(executable)?,
            model.to_str()?,
            stamp(model)?,
        ))
        .ok()?;
        let identity = hex::encode(Sha256::digest(key));
        Some(Self(
            data.join("transcription-recovery")
                .join(format!("{identity}.srt")),
        ))
    }

    pub(super) fn restore(&self, output: &Path) -> bool {
        if !fs::symlink_metadata(&self.0).is_ok_and(|info| current(&info)) {
            return false;
        }
        match read_srt(&self.0) {
            Ok(text) => fs::write(output, text).is_ok(),
            Err(_) => {
                self.remove();
                false
            }
        }
    }

    pub(super) fn save(&self, recognized: &Path) -> io::Result<()> {
        let text = read_srt(recognized)?;
        let directory = self.0.parent().expect("recovery draft parent");
        fs::create_dir_all(directory)?;
        if !fs::symlink_metadata(directory)?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(text.as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist(&self.0)?;
        prune(directory, &self.0);
        Ok(())
    }

    pub(super) fn remove(&self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stamp(path: &Path) -> Option<SourceStamp> {
    let metadata = fs::metadata(path).ok()?;
    metadata
        .is_file()
        .then(|| SourceStamp::from_metadata(&metadata))
        .flatten()
}

fn current(metadata: &Metadata) -> bool {
    metadata.is_file()
        && metadata
            .modified()
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age <= MAX_AGE)
}

fn read_srt(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_DRAFT_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_DRAFT_BYTES || !subtitle_translation::valid_srt(&text) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

fn prune(directory: &Path, preserve: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut drafts = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path == preserve
            || path.extension().is_none_or(|ext| ext != "srt")
            || !path
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        {
            continue;
        }
        let Ok(info) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !info.is_file() {
            continue;
        }
        if current(&info) {
            drafts.push((info.modified().ok(), path));
        } else {
            let _ = fs::remove_file(path);
        }
    }
    drafts.sort_unstable_by(|left, right| right.0.cmp(&left.0));
    for (_, path) in drafts.into_iter().skip(MAX_DRAFTS - 1) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription::Language;

    #[test]
    fn drafts_are_reusable_only_for_the_same_source_and_recognition_settings() {
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("原片.mkv");
        let executable = work.path().join("whisper-cli");
        let model = work.path().join("model.bin");
        for file in [&source, &executable, &model] {
            fs::write(file, b"fixture").unwrap();
        }
        let mut settings = TranscriptionSettings {
            executable: Some(executable.to_string_lossy().into_owned()),
            model: Some(model.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let recognized = work.path().join("recognized.srt");
        let output = work.path().join("output.srt");
        let srt = "1\n00:00:01,000 --> 00:00:03,000\nTest caption.\n";
        fs::write(&recognized, srt).unwrap();
        let draft = |index, settings: &TranscriptionSettings| {
            Draft::for_source(work.path(), &source, index, settings).unwrap()
        };
        let saved = draft(0, &settings);
        saved.save(&recognized).unwrap();
        assert!(draft(0, &settings).restore(&output));
        assert_eq!(fs::read_to_string(output).unwrap(), srt);
        fs::OpenOptions::new()
            .write(true)
            .open(&saved.0)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - MAX_AGE - Duration::from_secs(60))
            .unwrap();
        assert!(!draft(0, &settings).restore(&recognized));
        saved.save(&recognized).unwrap();
        assert!(!draft(1, &settings).restore(&recognized));
        settings.language = Language::En;
        assert!(!draft(0, &settings).restore(&recognized));
        settings.language = Language::Auto;
        fs::write(&model, b"different model").unwrap();
        assert!(!draft(0, &settings).restore(&recognized));
        let replaced_model = draft(0, &settings);
        replaced_model.save(&recognized).unwrap();
        fs::write(&source, b"different media").unwrap();
        assert!(!draft(0, &settings).restore(&recognized));
        fs::write(&saved.0, b"invalid SRT").unwrap();
        assert!(!saved.restore(&recognized));
        assert!(!saved.0.exists());
        replaced_model.remove();
        assert!(!replaced_model.0.exists());
    }
}
