//! Offline subscription boundary regressions; all data is simulated and isolated.
mod common;
use common::{assert_error_contains, assert_ok_and_extract_data, fresh_home, onchainos, scrubbed};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
};

fn session(home: &Path, channel: &str) -> PathBuf {
    let dir = home.join("watch/ws_abc123");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("config.json"),
        json!({"channels":[channel],"created_at":0}).to_string(),
    )
    .unwrap();
    fs::write(dir.join("status"), "stopped|0").unwrap();
    dir
}

fn run(home: &Path, command: &str, id: &str, channel: Option<&str>, extra: &[&str]) -> Output {
    let mut cmd = onchainos();
    scrubbed(&mut cmd, home)
        .args(["ws", command])
        .arg(format!("--id={id}"));
    if let Some(channel) = channel {
        cmd.arg(format!("--channel={channel}"));
    }
    cmd.args(extra).output().unwrap()
}

#[test]
fn invalid_ids_fail_before_access_in_poll_and_daemon() {
    let (_guard, home) = fresh_home("ws_poll_ids");
    let outside = home.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("events.price.0.jsonl"), "{\"outside\":true}\n").unwrap();
    fs::write(outside.join("cursor.price"), "marker").unwrap();
    for id in [
        "",
        ".",
        "..",
        "../outside",
        "ws_abc123/../outside",
        "ws_abc123/",
        "ws_abc123\\x",
        "C:\\outside",
        "C:outside",
        "\\\\server\\share",
        "ws_ABC123",
        "ws_abc12g",
        "watch_123456",
        outside.to_str().unwrap(),
    ] {
        for command in ["poll", "run-daemon"] {
            let output = run(
                &home,
                command,
                id,
                (command == "poll").then_some("price"),
                &[],
            );
            assert_error_contains(&output, &["invalid session ID"]);
            assert!(!String::from_utf8_lossy(&output.stdout).contains("\"outside\":true"));
            assert_eq!(fs::read(outside.join("cursor.price")).unwrap(), b"marker");
            assert!(!outside.join("pid").exists());
            assert!(!outside.join("status").exists());
        }
    }
    assert!(!home.join("watch").exists());
}

#[test]
fn explicit_and_default_unsafe_channels_preserve_state() {
    let (_guard, home) = fresh_home("ws_poll_channels");
    let dir = session(&home, "price");
    let original = fs::read(dir.join("config.json")).unwrap();
    for channel in [
        "",
        ".",
        "..",
        "foo/bar",
        "foo\\bar",
        "/absolute",
        "C:wallets",
        "\\\\server\\share",
        "trailing.",
        "trailing ",
        "NUL",
        "con.txt",
        "COM1",
        "LPT9",
        "foo?bar",
        "foo*bar",
        "foo\nbar",
    ] {
        assert_error_contains(
            &run(&home, "poll", "ws_abc123", Some(channel), &[]),
            &["invalid channel"],
        );
        // A default selected from persisted configuration needs the same check.
        fs::write(
            dir.join("config.json"),
            json!({"channels":[channel],"created_at":0}).to_string(),
        )
        .unwrap();
        for command in ["poll", "run-daemon"] {
            assert_error_contains(
                &run(&home, command, "ws_abc123", None, &[]),
                &["invalid channel"],
            );
        }
        assert_eq!(fs::read(dir.join("status")).unwrap(), b"stopped|0");
        assert!(!dir.join("pid").exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::write(dir.join("config.json"), &original).unwrap();
    }
}

#[test]
fn missing_forged_and_unsubscribed_sessions_fail_without_cursor_writes() {
    let (_guard, home) = fresh_home("ws_poll_forged");
    for command in ["poll", "run-daemon"] {
        assert_error_contains(
            &run(&home, command, "ws_ffffff", None, &[]),
            &[if command == "poll" {
                "not found"
            } else {
                "does not exist"
            }],
        );
    }
    let dir = session(&home, "price");
    fs::write(dir.join("events.trades.0.jsonl"), "{\"outside\":true}\n").unwrap();
    assert_error_contains(
        &run(&home, "poll", "ws_abc123", Some("trades"), &[]),
        &["not subscribed"],
    );
    for config in [None, Some("{}"), Some("{\"channels\":[],\"created_at\":0}")] {
        if let Some(config) = config {
            fs::write(dir.join("config.json"), config).unwrap();
        } else {
            fs::remove_file(dir.join("config.json")).unwrap();
        }
        assert_error_contains(
            &run(&home, "poll", "ws_abc123", Some("price"), &[]),
            &["config"],
        );
        assert!(!dir.join("cursor.price").exists());
        assert!(!dir.join(".cursor.price.tmp").exists());
        assert!(!dir.join("pid").exists());
    }
}

#[test]
fn legal_explicit_default_and_filtered_poll_preserve_progress() {
    let (_guard, home) = fresh_home("ws_poll_progress");
    let dir = session(&home, "price");
    fs::write(
        dir.join("events.price.0.jsonl"),
        "{\"n\":1}\n{\"n\":2}\n{\"n\":3}\n",
    )
    .unwrap();
    for (n, channel) in [(1, Some("price")), (2, None), (3, Some("price"))] {
        let data = assert_ok_and_extract_data(&run(
            &home,
            "poll",
            "ws_abc123",
            channel,
            &["--limit", "1"],
        ));
        assert_eq!(
            data,
            json!({"daemon_status":"stopped", "new_count":1,"events":[{"n":n}]})
        );
        assert_eq!(
            fs::read_to_string(dir.join("cursor.price")).unwrap(),
            format!("0|{}", n * 8)
        );
        assert!(!dir.join(".cursor.price.tmp").exists());
    }
    assert_eq!(
        assert_ok_and_extract_data(&run(&home, "poll", "ws_abc123", None, &[]))["new_count"],
        0
    );
    let ch = "kol_smartmoney-tracker-activity";
    session(&home, ch);
    let events: Vec<_> = [1, 10, 20].iter().enumerate().map(|(i, amount)| json!({"walletAddress":"test", "tradeType":"1", "quoteTokenAmount":amount.to_string(),"tradeTime":i.to_string(), "quoteTokenSymbol":"USD", "tokenSymbol":"TEST", "tokenContractAddress":"test-token", "chainIndex":"1", "tokenPrice":"1", "marketCap":"100", "realizedPnlUsd":"0"})).collect();
    let lines: Vec<_> = events.iter().map(|e| format!("{e}\n")).collect();
    fs::write(dir.join(format!("events.{ch}.0.jsonl")), lines.concat()).unwrap();
    let data = assert_ok_and_extract_data(&run(
        &home,
        "poll",
        "ws_abc123",
        None,
        &["--min-quote-amount", "5", "--limit", "1"],
    ));
    assert_eq!(data["trades"], json!([events[1]]));
    assert_eq!(
        fs::read_to_string(dir.join(format!("cursor.{ch}"))).unwrap(),
        format!("0|{}", lines[0].len() + lines[1].len())
    );
    let data = assert_ok_and_extract_data(&run(
        &home,
        "poll",
        "ws_abc123",
        Some(ch),
        &["--limit", "1"],
    ));
    assert_eq!(data["trades"], json!([events[2]]));
    assert_eq!(
        assert_ok_and_extract_data(&run(&home, "poll", "ws_abc123", None, &[]))["new_count"],
        0
    );
}

#[test]
fn safe_corrupt_sessions_remain_visible_in_list() {
    let (_guard, home) = fresh_home("ws_poll_corrupt_list");
    let dir = session(&home, "price");
    fs::write(dir.join("config.json"), "{ broken").unwrap();
    let output = run(&home, "run-daemon", "ws_abc123", None, &[]);
    assert_error_contains(&output, &["corrupt"]);
    assert!(!dir.join("pid").exists());
    let output = scrubbed(&mut onchainos(), &home)
        .args(["ws", "list"])
        .output()
        .unwrap();
    let data = assert_ok_and_extract_data(&output);
    assert_eq!(data[0]["id"], "ws_abc123");
    assert_eq!(data[0]["channels"], json!([]));
    assert_eq!(
        fs::read_to_string(dir.join("status"))
            .unwrap()
            .split('|')
            .next(),
        Some("config_corrupt")
    );
}

#[cfg(unix)]
#[test]
fn hard_linked_events_and_cursor_temp_preserve_external_marker() {
    let (_guard, home) = fresh_home("ws_poll_hardlinks");
    let dir = session(&home, "price");
    let marker = home.join("external-marker");
    fs::write(&marker, "{\"outside\":true}\n").unwrap();
    for name in ["events.price.0.jsonl", ".cursor.price.tmp"] {
        let path = dir.join(name);
        fs::hard_link(&marker, &path).unwrap();
        for command in ["poll", "run-daemon"] {
            assert_error_contains(
                &run(&home, command, "ws_abc123", None, &[]),
                &["unsafe", "hard links"],
            );
        }
        assert_eq!(fs::read(&marker).unwrap(), b"{\"outside\":true}\n");
        assert!(!dir.join("cursor.price").exists());
        fs::remove_file(path).unwrap();
    }
}

#[cfg(any(unix, windows))]
fn file_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(target, link).unwrap();
}

#[cfg(any(unix, windows))]
fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link).unwrap();
}

#[cfg(any(unix, windows))]
#[test]
fn links_at_root_session_and_every_operation_file_preserve_external_data() {
    let (_guard, home) = fresh_home("ws_poll_links");
    let outside = home.join("outside");
    fs::create_dir(&outside).unwrap();
    let marker = outside.join("wallet-config.json");
    fs::write(&marker, "{\"outside\":true}\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let dir = session(&home, "price");
    for name in [
        "config.json",
        ".config.json.tmp",
        "pid",
        "status",
        ".status.tmp",
        "daemon.log",
        "events.price.0.jsonl",
        "events.price.1.jsonl",
        "events.price.4294967295.jsonl",
        "cursor.price",
        ".cursor.price.tmp",
        "CONFIG.JSON",
        "EVENTS.PRICE.0.JSONL",
        ".CURSOR.PRICE.TMP",
    ] {
        let path = dir.join(name);
        let original = fs::read(&path).ok();
        if path.exists() {
            fs::remove_file(&path).unwrap();
        }
        file_link(&marker, &path);
        for command in ["poll", "run-daemon"] {
            assert_error_contains(&run(&home, command, "ws_abc123", None, &[]), &["unsafe"]);
        }
        assert_eq!(fs::read(&marker).unwrap(), b"{\"outside\":true}\n");
        #[cfg(unix)]
        assert_eq!(common::file_mode(&marker), 0o644);
        fs::remove_file(&path).unwrap();
        if let Some(original) = original {
            fs::write(&path, original).unwrap();
        }
    }
    // Dangling links must be rejected too, without creating their target.
    file_link(&outside.join("missing"), &dir.join(".cursor.price.tmp"));
    assert_error_contains(&run(&home, "poll", "ws_abc123", None, &[]), &["unsafe"]);
    assert!(!outside.join("missing").exists());
    fs::remove_file(dir.join(".cursor.price.tmp")).unwrap();
    fs::rename(&dir, outside.join("session")).unwrap();
    dir_link(&outside.join("session"), &dir);
    for command in ["poll", "run-daemon"] {
        assert_error_contains(&run(&home, command, "ws_abc123", None, &[]), &["unsafe"]);
    }
    fs::remove_dir_all(home.join("watch")).unwrap();
    dir_link(&outside, &home.join("watch"));
    for command in ["poll", "run-daemon"] {
        assert_error_contains(&run(&home, command, "ws_abc123", None, &[]), &["unsafe"]);
    }
    assert!(!outside.join("pid").exists());
    assert_eq!(fs::read(&marker).unwrap(), b"{\"outside\":true}\n");
}
