mod common;

use common::{fresh_home, onchainos, parse_stdout_json, scrubbed};
use serde_json::json;
use sha2::Digest;
use std::fs;

#[test]
fn guide_check_help_and_required_job_contract() {
    onchainos()
        .args(["agent", "autotrade-guide-check", "--help"])
        .assert()
        .failure();
    onchainos()
        .args(["agent", "guide-get", "--help"])
        .assert()
        .failure();
    onchainos()
        .args(["agent", "guide-check", "--help"])
        .assert()
        .success()
        .stdout(predicates::str::contains("--job-id"));
    onchainos()
        .args(["agent", "guide-check"])
        .assert()
        .failure();
}

#[test]
fn guide_check_missing_or_unsafe_baseline_returns_stable_json_without_business_state() {
    let (_guard, home) = fresh_home("guide_check_missing");
    for (job, reason) in [
        ("job-7", "local_baseline_missing"),
        ("../job-7", "invalid_job_id"),
    ] {
        let mut cmd = onchainos();
        let output = scrubbed(&mut cmd, &home)
            .args(["agent", "guide-check", "--job-id", job])
            .output()
            .unwrap();
        assert!(output.status.success());
        let data = parse_stdout_json(&output)["data"].clone();
        assert_eq!(
            data,
            json!({"status":"unavailable","jobId":job,"reason":reason})
        );
        for path in ["autotrade", "subscription/consent", "sessions"] {
            assert!(!home.join(path).exists());
        }
    }
}

#[test]
fn guide_check_without_authenticated_buyer_cannot_use_metadata_as_authorization() {
    let (_guard, home) = fresh_home("guide_check_binding");
    let (file, content) = write_local_guide(&home, "Original Guide\r\n");
    let mut cmd = onchainos();
    let output = scrubbed(&mut cmd, &home)
        .args(["agent", "guide-check", "--job-id", "job-7"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        parse_stdout_json(&output)["data"],
        json!({"status":"unavailable","jobId":"job-7","reason":"binding_unverified"})
    );
    assert_eq!(fs::read_to_string(file).unwrap(), content);
    for path in ["autotrade/consent", "subscription/consent", "sessions"] {
        assert!(!home.join(path).exists());
    }
}

fn write_local_guide(home: &std::path::Path, body: &str) -> (std::path::PathBuf, String) {
    let file = home.join("autotrade/guide/job-7.md");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let hash = hex::encode(sha2::Sha256::digest(body.as_bytes()));
    let content = format!(
        "<!-- onchainos-autotrade:guide\n{}\n-->\n\n{body}",
        json!({"version":1,"jobId":"job-7","serviceId":"123e4567-e89b-12d3-a456-426614174000",
            "providerAgentId":"42","sourceHash":hash,"createdAt":1})
    );
    fs::write(&file, &content).unwrap();
    (file, content)
}

#[test]
fn guide_check_modified_body_returns_integrity_reason_without_auth_or_writes() {
    let (_guard, home) = fresh_home("guide_check_integrity");
    let (file, content) = write_local_guide(&home, "Original Guide\r\n");
    let edited = content.replace("Original Guide", "Changed Guide");
    fs::write(&file, &edited).unwrap();
    let mut cmd = onchainos();
    let output = scrubbed(&mut cmd, &home)
        .args(["agent", "guide-check", "--job-id", "job-7"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        parse_stdout_json(&output)["data"],
        json!({"status":"unavailable","jobId":"job-7","reason":"local_guide_integrity_mismatch"})
    );
    assert_eq!(fs::read_to_string(file).unwrap(), edited);
    for path in [
        "guide-references",
        "autotrade/consent",
        "subscription/consent",
        "sessions",
    ] {
        assert!(!home.join(path).exists());
    }
}
