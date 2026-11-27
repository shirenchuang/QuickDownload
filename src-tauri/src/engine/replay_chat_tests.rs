use super::*;
use crate::{model::Status, queue::Queue, smoke::options};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

const URL: &str = "https://www.youtube.com/watch?v=5eON_8rgKzk";
const CHAT: &str = concat!(
    r#"{"replayChatItemAction":{"videoOffsetTimeMsec":"1700","actions":["#,
    r#"{"addChatItemAction":{"item":{"liveChatTextMessageRenderer":{"authorName":{"simpleText":"观众"},"message":{"runs":[{"text":"你好"}]}}}}}"#,
    r#"]}}"#,
    "\n",
);

fn fixture(state: &str, protocol: &str) -> Value {
    json!({
        "id": "5eON_8rgKzk",
        "title": "回放允许",
        "extractor": "youtube",
        "extractor_key": "Youtube",
        "webpage_url": URL,
        "live_status": state,
        "formats": [{
            "format_id": "18", "ext": "mp4", "height": 360,
            "url": "http://127.0.0.1:9/not-downloaded.mp4",
            "acodec": "mp4a", "vcodec": "avc1"
        }],
        "subtitles": {
            "live_chat": [{ "ext": "json", "protocol": protocol, "data": CHAT }],
            "en": [{ "ext": "vtt", "data": "WEBVTT\n\n" }]
        }
    })
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

#[tokio::test]
#[ignore = "requires the bundled yt-dlp executable"]
async fn saves_only_youtube_replay_chat_and_guards_stale_live_results() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
    let mut tools = Tools::discover(&resources, root.join("cache"));
    let real_engine = tools.yt_dlp.take().unwrap();
    let source = root.join("fixture.info.json");
    let shim = root.join("fixture-yt-dlp");
    fs::write(
        &shim,
        format!(
            "#!/bin/sh\nexec {} --load-info-json {} \"$@\"\n",
            shell_quote(&real_engine),
            shell_quote(&source)
        ),
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
    tools.yt_dlp = Some(shim);
    let document = fixture("was_live", "youtube_live_chat_replay");
    fs::write(&source, document.to_string()).unwrap();
    let item = media_with_url(&document, URL.into(), None, false, None);
    assert_eq!(item.replay_chat, Some(true));
    assert_eq!(
        item.subtitles
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        ["en"]
    );
    let settings = Settings {
        destination: root.join("downloads").to_string_lossy().into_owned(),
        concurrency: 1,
        connection: Connection {
            direct: true,
            ..Default::default()
        },
        transcription: Default::default(),
        folder_by: Default::default(),
    };
    let queue = Queue::open(&root.join("queue.sqlite3"), settings.clone(), tools.clone()).unwrap();
    queue.set_paused(true).unwrap();
    let mut recipe = options(Mode::Chat);
    recipe.selection.filters = vec!["title *= '回放'".into(), "title *= '允许'".into()];
    queue.enqueue(vec![item.clone()], recipe.clone()).unwrap();
    let mut task = queue.snapshot().tasks.remove(0);
    let planned = tools
        .simulate_download_plan(
            vec![item.clone()],
            recipe,
            settings.connection.clone(),
            None,
        )
        .await
        .unwrap();
    let planned = serde_json::to_value(planned).unwrap();
    assert_eq!(
        planned["rows"][0]["sidecars"][0],
        json!({"name": "回放允许.live_chat.json", "kind": "replayChat"}),
        "{planned}"
    );
    assert_eq!(planned["rows"][0]["files"], json!([]));
    assert_eq!(planned["rows"][0]["sourceBytes"], Value::Null);
    let (_cancel, cancel) = watch::channel(false);
    let (_finish, finish) = watch::channel(false);
    let result = tools
        .download(
            &task,
            &settings,
            cancel.clone(),
            finish.clone(),
            None,
            |_| {},
        )
        .await
        .unwrap();
    assert!(matches!(result, DownloadOutcome::Published(_)));
    let staging = staging_dir(&task);
    let chat = select_output(&task, &staging).unwrap();
    assert_eq!(fs::read_to_string(&chat).unwrap(), CHAT);
    assert_eq!(
        output_files(&staging).unwrap().as_slice(),
        std::slice::from_ref(&chat)
    );
    let published = published_dir(&task);
    fs::rename(&staging, &published).unwrap();
    task.output_path = Some(
        published
            .join(chat.file_name().unwrap())
            .to_string_lossy()
            .into_owned(),
    );
    task.status = Status::Done;
    let inventory =
        serde_json::to_value(crate::output_inventory::inventory(&task).unwrap()).unwrap();
    assert_eq!(inventory["files"][0]["kind"], "replayChat");
    assert_eq!(inventory["files"][0]["review"], "replayChat");
    assert_eq!(inventory["files"][0]["primary"], true);
    assert!(crate::output_inventory::playback_file(&task)
        .unwrap()
        .is_none());
    let archived =
        crate::replay_chat_file(&task, chat.file_name().unwrap().to_str().unwrap()).unwrap();
    let page = serde_json::to_value(
        crate::replay_chat_archive::page(&archived, &Default::default(), None).unwrap(),
    )
    .unwrap();
    assert_eq!(page["rows"][0]["text"], "你好");
    assert_eq!(page["rows"][0]["offsetMillis"], 1700);
    assert!(crate::replay_chat_file(&task, "../other.live_chat.json").is_err());

    let live = fixture("is_live", "youtube_live_chat");
    fs::write(&source, live.to_string()).unwrap();
    assert_eq!(
        media_with_url(&live, URL.into(), None, false, None).replay_chat,
        Some(false)
    );
    let known_live = media_with_url(&live, URL.into(), None, false, None);
    assert!(queue
        .enqueue(vec![known_live], task.options.clone())
        .is_err());
    task.id = uuid::Uuid::new_v4().to_string();
    task.folder_name = None;
    let result = tools
        .download(
            &task,
            &settings,
            cancel.clone(),
            finish.clone(),
            None,
            |_| {},
        )
        .await;
    assert!(
        matches!(result, Ok(DownloadOutcome::Filtered(_)))
            || result
                .as_ref()
                .is_err_and(|error| error.contains("没有可下载")),
        "{}",
        result
            .err()
            .unwrap_or_else(|| "正在直播的记录进入了下载流程".into())
    );
    assert!(output_files(&staging_dir(&task)).unwrap().is_empty());

    let mut unavailable = fixture("was_live", "youtube_live_chat_replay");
    unavailable["subtitles"]
        .as_object_mut()
        .unwrap()
        .remove("live_chat");
    fs::write(&source, unavailable.to_string()).unwrap();
    let mut no_chat = media_with_url(&unavailable, URL.into(), None, false, None);
    assert_eq!(no_chat.replay_chat, Some(false));
    use crate::subscriptions::live::{Disposition, Policy};
    assert_eq!(
        Policy::OnAir.disposition(&item, &task.options),
        Disposition::Ready
    );
    assert_eq!(
        Policy::OnAir.disposition(&no_chat, &task.options),
        Disposition::Exclude
    );
    no_chat.live_status = Some("is_live".into());
    assert_eq!(
        Policy::OnAir.disposition(&no_chat, &task.options),
        Disposition::Wait
    );
    let error = tools
        .download(&task, &settings, cancel, finish, None, |_| {})
        .await
        .err()
        .unwrap();
    assert_eq!(error, crate::replay_chat::MISSING);
    assert!(output_files(&staging_dir(&task)).unwrap().is_empty());
}
