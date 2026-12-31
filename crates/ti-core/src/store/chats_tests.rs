use super::*;

fn store(dir: &Path, device: &str) -> ChatStore {
    ChatStore::new(
        AppPaths::new(dir.join("app-data"), dir.join("logs")),
        device.to_string(),
    )
}

fn body(text: &str) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("text".into(), json!(text));
    map
}

#[test]
fn create_writes_chat_json_inside_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let s = store(dir.path(), "dev-a");
    let chat = s.create(&root).unwrap();
    assert!(crate::ulid::is_valid(&chat.id));
    let json = root
        .join(".texas-inference/chats")
        .join(&chat.id)
        .join("chat.json");
    assert!(json.is_file());
    assert_eq!(list(&root)[0].id, chat.id);
    assert_eq!(list(&root)[0].created_device, "dev-a");
}

#[test]
fn per_device_files_merge_in_order_and_skip_bad_lines() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let a = store(dir.path(), "dev-a");
    let chat = a.create(&root).unwrap();
    a.append("p", &root, &chat.id, "user_message", body("one"))
        .unwrap();
    std::thread::sleep(Duration::from_millis(3));
    a.append("p", &root, &chat.id, "user_message", body("three"))
        .unwrap();
    let chat_folder = chats_dir(&root).join(&chat.id);
    // A second device's file with an interleaved event, a corrupt middle
    // line, and a torn last line.
    let mine = std::fs::read_to_string(chat_folder.join("events.dev-a.jsonl")).unwrap();
    let first = StoredEvent::parse(mine.lines().next().unwrap()).unwrap();
    let mut second = first.clone();
    second.device = "dev-b".into();
    second.seq = 1;
    second.ts = {
        let third = StoredEvent::parse(mine.lines().nth(1).unwrap()).unwrap();
        // Between the two of dev-a.
        if first.ts < third.ts {
            first.ts.clone() + "~"
        } else {
            first.ts.clone()
        }
    };
    second.body = body("two");
    let other = format!(
        "{}\n{{not json\n{}\n{{\"type\":\"user_mess",
        second.to_line(),
        {
            let mut dup = second.clone();
            dup.body = body("duplicate");
            dup.to_line()
        }
    );
    std::fs::write(chat_folder.join("events.dev-b.jsonl"), other).unwrap();
    // A sync conflict copy of dev-a's file is merged without duplicates.
    std::fs::write(chat_folder.join("events.dev-a (1).jsonl"), &mine).unwrap();
    let loaded = load(a.app_data(), &root, &chat.id, "dev-a");
    let texts: Vec<_> = loaded
        .events
        .iter()
        .map(|e| e.body["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(texts, vec!["one", "two", "three"]);
    assert_eq!(loaded.unreadable, 2);
}

#[test]
fn seq_continues_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let chat = store(dir.path(), "d").create(&root).unwrap();
    store(dir.path(), "d")
        .append("p", &root, &chat.id, "x", body("1"))
        .unwrap();
    store(dir.path(), "d")
        .append("p", &root, &chat.id, "x", body("2"))
        .unwrap();
    let loaded = load(&dir.path().join("app-data"), &root, &chat.id, "d");
    let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2]);
}

#[cfg(unix)]
#[test]
fn a_failed_append_is_kept_then_saved_to_unsaved_and_flushed_on_open() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("NOTE: running as root, permissions do not apply; skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let s = store(dir.path(), "d");
    let chat = s.create(&root).unwrap();
    let folder = chats_dir(&root).join(&chat.id);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let err = s
        .append("p", &root, &chat.id, "user_message", body("kept"))
        .unwrap_err();
    assert_eq!(err.chat_id, chat.id);
    assert!(s.has_pending(&chat.id));
    s.save_unsaved().unwrap();
    assert!(
        dir.path()
            .join("app-data/unsaved/p")
            .join(format!("{}.jsonl", chat.id))
            .is_file()
    );
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(s.flush_unsaved("p", &root), 1);
    let loaded = load(s.app_data(), &root, &chat.id, "d");
    assert_eq!(loaded.events.len(), 1);
    assert_eq!(loaded.events[0].body["text"], "kept");
}

#[test]
fn pending_lines_flush_on_retry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let s = store(dir.path(), "d");
    // The chat folder does not exist yet, so the append fails.
    let id = crate::ulid::new();
    assert!(s.append("p", &root, &id, "x", body("1")).is_err());
    assert!(s.append("p", &root, &id, "x", body("2")).is_err());
    std::fs::create_dir_all(chats_dir(&root).join(&id)).unwrap();
    let (saved, failed) = s.retry_pending(true);
    assert_eq!(saved, vec![id.clone()]);
    assert!(failed.is_empty());
    let loaded = load(s.app_data(), &root, &id, "d");
    assert_eq!(loaded.events.len(), 2);
}

#[test]
fn stored_line_round_trips_and_rejects_partial_events() {
    let event = StoredEvent {
        kind: "tool_call".into(),
        ts: "2026-12-04T00:00:00.000Z".into(),
        device: "d".into(),
        seq: 7,
        chat_id: "c".into(),
        body: body("x"),
    };
    assert_eq!(StoredEvent::parse(&event.to_line()), Some(event));
    assert!(StoredEvent::parse(r#"{"type":"x","ts":"t","device":"d","chatId":"c"}"#).is_none());
    assert!(StoredEvent::parse("[1,2]").is_none());
}

#[test]
fn folders_that_are_not_ulids_are_not_chats() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(chats_dir(&root).join("not-a-chat")).unwrap();
    std::fs::write(chats_dir(&root).join("not-a-chat/chat.json"), "{}").unwrap();
    assert!(list(&root).is_empty());
}

/// Audit B2: a line whose device is not the device its file names is
/// dropped, so one file cannot speak for another device.
#[test]
fn a_line_must_name_the_device_of_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let s = store(dir.path(), "dev-a");
    let chat = s.create(&root).unwrap();
    s.append("p", &root, &chat.id, "user_message", body("mine"))
        .unwrap();
    let folder = chats_dir(&root).join(&chat.id);
    let forged = StoredEvent {
        kind: "user_message".into(),
        ts: "2999-01-01T00:00:00.000Z".into(),
        device: "dev-a".into(),
        seq: 99,
        chat_id: chat.id.clone(),
        body: body("forged as dev-a"),
    };
    std::fs::write(folder.join("events.laptop.jsonl"), forged.to_line() + "\n").unwrap();
    let mut conflict = forged.clone();
    conflict.device = "laptop".into();
    conflict.body = body("conflict copy");
    std::fs::write(
        folder.join("events.laptop (1).jsonl"),
        conflict.to_line() + "\n",
    )
    .unwrap();
    let loaded = load(s.app_data(), &root, &chat.id, "dev-a");
    let texts: Vec<_> = loaded
        .events
        .iter()
        .map(|e| e.body["text"].clone())
        .collect();
    assert_eq!(texts, vec![json!("mine"), json!("conflict copy")]);
    assert_eq!(loaded.unreadable, 1);
}

/// Audit M2: links in the chats path are never followed, for reads or
/// writes.
#[cfg(unix)]
#[test]
fn links_in_the_chat_path_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(root.join(".texas-inference")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let s = store(dir.path(), "d");
    // The chats folder itself is a link.
    std::os::unix::fs::symlink(&outside, chats_dir(&root)).unwrap();
    assert!(s.create(&root).is_err());
    let id = crate::ulid::new();
    std::fs::create_dir_all(outside.join(&id)).unwrap();
    std::fs::write(outside.join(&id).join("chat.json"), "{}").unwrap();
    assert!(list(&root).is_empty());
    assert!(s.append("p", &root, &id, "x", body("1")).is_err());
    assert_eq!(
        std::fs::read_dir(outside.join(&id)).unwrap().count(),
        1,
        "nothing written outside"
    );
    // A device file that is a link.
    std::fs::remove_file(chats_dir(&root)).unwrap();
    let chat = s.create(&root).unwrap();
    let file = chats_dir(&root).join(&chat.id).join("events.d.jsonl");
    std::os::unix::fs::symlink(outside.join("target.jsonl"), &file).unwrap();
    assert!(s.append("p", &root, &chat.id, "x", body("1")).is_err());
    assert!(!outside.join("target.jsonl").exists());
}

/// Audit m5: oversized lines are not kept as written.
#[test]
fn oversized_lines_are_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let s = store(dir.path(), "d");
    let chat = s.create(&root).unwrap();
    s.append("p", &root, &chat.id, "x", body(&"a".repeat(LINE_CAP + 10)))
        .unwrap();
    let loaded = load(s.app_data(), &root, &chat.id, "d");
    assert_eq!(loaded.events.len(), 1);
    assert!(loaded.events[0].body.contains_key("oversize"));
}
