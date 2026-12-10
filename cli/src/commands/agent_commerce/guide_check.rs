//! Authenticated, read-only Guide comparison. Metadata never grants access.

use std::future::Future;
use std::io::Read;
use std::path::Path;

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{guide_hash::sha256_hex, task};
use task::common::autotrade::{grants::job_id_is_safe, guide};
use task::user::subscription_ops::fetch_subscribe_detail_for_agent;

const MAX_BASELINE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GuideCheck {
    status: &'static str,
    job_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_guide: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_guide: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

impl GuideCheck {
    fn unavailable(job_id: &str, reason: &'static str) -> Self {
        Self {
            status: "unavailable",
            job_id: job_id.to_owned(),
            service_id: None,
            provider_agent_id: None,
            source_hash: None,
            remote_hash: None,
            remote_guide: None,
            baseline_guide: None,
            reason: Some(reason),
        }
    }
}

fn normalize_hash(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let hash = lower.strip_prefix("sha256:").unwrap_or(&lower);
    (hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit())).then(|| hash.to_owned())
}

fn io_reason(error: std::io::Error) -> &'static str {
    if error.kind() == std::io::ErrorKind::NotFound {
        "local_baseline_missing"
    } else {
        "unsafe_local_path"
    }
}

// Directory handles prevent symlink swaps between validation and read on Unix.
// Refuse symlinks at each child component; no directories or records are created.
#[cfg(unix)]
fn open_baseline(home: &Path, job_id: &str) -> std::io::Result<std::fs::File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};

    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(home.canonicalize()?)?;
    for (name, directory) in [
        ("autotrade".to_owned(), true),
        ("guide".to_owned(), true),
        (format!("{job_id}.md"), false),
    ] {
        let name = CString::new(name)?;
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | libc::O_NONBLOCK
            | if directory { libc::O_DIRECTORY } else { 0 };
        // SAFETY: name is NUL-terminated, file owns a live directory descriptor,
        // and a successful descriptor is immediately owned by a File.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        file = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    Ok(file)
}

#[cfg(windows)]
fn open_baseline(home: &Path, job_id: &str) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const OPEN_REPARSE_POINT: u32 = 0x00200000;
    const BACKUP_SEMANTICS: u32 = 0x02000000;
    let root = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(home.canonicalize()?)?;
    if root.metadata()?.file_type().is_symlink() {
        return Err(std::io::Error::other("unsafe Guide root"));
    }
    let expected = final_windows_path(&root)?
        .join("autotrade")
        .join("guide")
        .join(format!("{job_id}.md"));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(&expected)?;
    // Check the opened handle, not a path that could change before the read.
    if file.metadata()?.file_type().is_symlink() || final_windows_path(&file)? != expected {
        return Err(std::io::Error::other("unsafe Guide path"));
    }
    Ok(file)
}

#[cfg(windows)]
fn final_windows_path(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFinalPathNameByHandleW(
            handle: *mut std::ffi::c_void,
            path: *mut u16,
            size: u32,
            flags: u32,
        ) -> u32;
    }
    // SAFETY: the borrowed File owns a live handle; a null buffer with size 0 requests its length.
    let size =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), std::ptr::null_mut(), 0, 0) };
    if size == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut path = vec![0; size as usize + 1];
    // SAFETY: path points to the writable UTF-16 buffer of the supplied length; handle remains live.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            0,
        )
    };
    if length == 0 || length as usize >= path.len() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&path[..length as usize]).into())
}

#[cfg(not(any(unix, windows)))]
fn open_baseline(_home: &Path, _job_id: &str) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::other(
        "safe Guide reads unavailable on this platform",
    ))
}

fn read_baseline(
    home: &Path,
    job_id: &str,
) -> std::result::Result<(guide::GuideFile, String), &'static str> {
    if !job_id_is_safe(job_id) {
        return Err("invalid_job_id");
    }
    let file = open_baseline(home, job_id).map_err(io_reason)?;
    if !file.metadata().map_err(io_reason)?.is_file() {
        return Err("unsafe_local_path");
    }
    let mut bytes = Vec::new();
    file.take(MAX_BASELINE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_reason)?;
    if bytes.len() as u64 > MAX_BASELINE_BYTES {
        return Err("local_baseline_invalid");
    }
    let raw = String::from_utf8(bytes).map_err(|_| "local_baseline_invalid")?;
    let (mut metadata, body): (guide::GuideFile, &str) =
        guide::parse_markdown_document("guide", &raw).map_err(|_| "local_baseline_invalid")?;
    if metadata.version != guide::GUIDE_VERSION
        || metadata.job_id != job_id
        || Uuid::parse_str(&metadata.service_id).is_err()
        || metadata
            .provider_agent_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        || body.trim().is_empty()
    {
        return Err("local_baseline_invalid");
    }
    metadata.source_hash = normalize_hash(&metadata.source_hash).ok_or("local_baseline_invalid")?;
    if sha256_hex(body.as_bytes()) != metadata.source_hash {
        return Err("local_guide_integrity_mismatch");
    }
    Ok((metadata, body.to_owned()))
}

fn select_buyer(agents: &[Value], owner: &str) -> Result<String> {
    let mut ids = agents
        .iter()
        .filter(|a| {
            a["role"].as_i64() == Some(task::common::AGENT_ROLE_USER)
                && a["ownerAddress"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(owner))
        })
        .filter_map(|a| a["agentId"].as_str().filter(|s| !s.trim().is_empty()));
    match (ids.next(), ids.next()) {
        (Some(id), None) => Ok(id.to_owned()),
        _ => anyhow::bail!("buyer binding unavailable"),
    }
}

async fn verified_buyer() -> Result<String> {
    let owner = task::common::current_account_xlayer_address()
        .ok_or_else(|| anyhow::anyhow!("current account unavailable"))?;
    let agents = task::common::fetch_my_agents_by_role_strict("user").await?;
    select_buyer(&agents, &owner)
}

fn verified_provider(
    metadata: &guide::GuideFile,
    buyer: &str,
    subscription: &Value,
) -> Option<String> {
    let provider = subscription["providerAgentId"]
        .as_str()
        .filter(|s| !s.trim().is_empty())?;
    let service = subscription["serviceId"].as_str()?;
    if subscription["jobId"].as_str() != Some(&metadata.job_id)
        || subscription["buyerAgentId"].as_str() != Some(buyer)
        || Uuid::parse_str(service).ok()? != Uuid::parse_str(&metadata.service_id).ok()?
        || metadata
            .provider_agent_id
            .as_deref()
            .is_some_and(|id| id != provider)
    {
        return None;
    }
    Some(provider.to_owned())
}

async fn check_with<I, Q, S, IF, QF, SF>(
    job_id: &str,
    home: &Path,
    identity: I,
    subscription: Q,
    service: S,
) -> GuideCheck
where
    I: FnOnce() -> IF,
    IF: Future<Output = Result<String>>,
    Q: FnOnce(String, String) -> QF,
    QF: Future<Output = Result<Value>>,
    S: FnOnce(String, String) -> SF,
    SF: Future<Output = Result<Option<Value>>>,
{
    let (metadata, body) = match read_baseline(home, job_id) {
        Ok(baseline) => baseline,
        Err(reason) => return GuideCheck::unavailable(job_id, reason),
    };
    let buyer = match identity().await {
        Ok(id) if !id.trim().is_empty() => id,
        _ => return GuideCheck::unavailable(job_id, "binding_unverified"),
    };
    let detail = match subscription(job_id.to_owned(), buyer.clone()).await {
        Ok(detail) => detail,
        Err(_) => return GuideCheck::unavailable(job_id, "binding_unverified"),
    };
    let provider = match verified_provider(&metadata, &buyer, &detail) {
        Some(id) => id,
        None => return GuideCheck::unavailable(job_id, "binding_unverified"),
    };
    let mut result = GuideCheck::unavailable(job_id, "remote_query_failed");
    result.service_id = Some(metadata.service_id.clone());
    result.provider_agent_id = Some(provider.clone());
    let row = match service(provider, metadata.service_id.clone()).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            result.reason = Some("remote_service_unverified");
            return result;
        }
        Err(_) => return result,
    };
    let Some(remote) = row["serviceGuide"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    else {
        result.reason = Some("remote_guide_missing");
        return result;
    };
    let Some(hash) = row["serviceGuideHash"].as_str().and_then(normalize_hash) else {
        result.reason = Some("remote_hash_invalid");
        return result;
    };
    let remote_hash = sha256_hex(remote.as_bytes());
    if remote_hash != hash {
        result.reason = Some("remote_hash_mismatch");
        return result;
    }
    result.status = if remote_hash == metadata.source_hash {
        "unchanged"
    } else {
        "changed"
    };
    if result.status == "changed" {
        result.baseline_guide = Some(body);
    }
    result.source_hash = Some(metadata.source_hash);
    result.remote_hash = Some(remote_hash);
    result.remote_guide = Some(remote.to_owned());
    result.reason = None;
    result
}

pub(super) async fn handle(job_id: &str) -> Result<()> {
    let result = match crate::home::onchainos_home() {
        Ok(home) => {
            check_with(
                job_id,
                &home,
                verified_buyer,
                |job, buyer| async move {
                    let mut client =
                        task::common::network::task_api_client::TaskApiClient::try_new()?;
                    fetch_subscribe_detail_for_agent(&mut client, &job, &buyer).await
                },
                |provider, service_id| async move {
                    task::common::find_service(&provider, &service_id).await
                },
            )
            .await
        }
        Err(_) => GuideCheck::unavailable(job_id, "local_baseline_missing"),
    };
    crate::output::success(result);
    Ok(())
}

#[cfg(test)]
mod tests;
