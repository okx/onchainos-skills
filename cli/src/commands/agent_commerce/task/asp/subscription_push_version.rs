//! Mandatory local compatibility gate for subscription push, independent of readiness.

use anyhow::{anyhow, bail, Result};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

const MIN_VERSION: &str = "0.2.20";
const PROBE_BUDGET: Duration = Duration::from_secs(3);
const OUTPUT_LIMIT: u64 = 4096;

fn version_error(reason: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("Subscription push requires okx-a2a >= {MIN_VERSION}; {reason}. Upgrade with `npm install -g @okxweb3/a2a-node@latest`.")
}

fn numeric_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && (value == "0" || !value.starts_with('0'))
}

fn identifiers(value: &str, prerelease: bool) -> bool {
    value.split('.').all(|part| {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (!prerelease
                || !part.bytes().all(|b| b.is_ascii_digit())
                || numeric_identifier(part))
    })
}

/// Validate the full SemVer grammar, then compare precedence with the fixed stable minimum.
/// Numeric strings are compared by length then digits, so valid large values cannot overflow.
fn supported_version(output: &[u8]) -> Result<()> {
    let raw = std::str::from_utf8(output)
        .map_err(|_| version_error("current version unverifiable: output is not UTF-8"))?;
    // Permit a single conventional LF/CRLF terminator, but no extra lines or decorations.
    let version = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    let invalid = || version_error("current version unverifiable: expected one valid SemVer line");
    let (release, build) = version
        .split_once('+')
        .map_or((version, None), |(a, b)| (a, Some(b)));
    if build.is_some_and(|value| !identifiers(value, false)) {
        return Err(invalid());
    }
    let (core, pre) = release
        .split_once('-')
        .map_or((release, None), |(a, b)| (a, Some(b)));
    if pre.is_some_and(|value| !identifiers(value, true)) {
        return Err(invalid());
    }
    let parts: Vec<_> = core.split('.').collect();
    if parts.len() != 3 || !parts.iter().all(|part| numeric_identifier(part)) {
        return Err(invalid());
    }
    let precedence = parts
        .iter()
        .zip(["0", "2", "20"])
        .map(|(a, b)| a.len().cmp(&b.len()).then_with(|| a.cmp(&b)))
        .find(|ordering| !ordering.is_eq())
        .unwrap_or(std::cmp::Ordering::Equal);
    if precedence.is_lt() || (precedence.is_eq() && pre.is_some()) {
        return Err(version_error(format!(
            "current version {version} is unsupported"
        )));
    }
    Ok(())
}

async fn read_bounded(pipe: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > OUTPUT_LIMIT {
        bail!("version output exceeded {OUTPUT_LIMIT} bytes per stream");
    }
    Ok(bytes)
}

pub(super) async fn ensure_supported() -> Result<()> {
    let probe = async {
        // Same bare program, PATH, cwd, and inherited environment as the later batch send.
        let mut child = tokio::process::Command::new("okx-a2a")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("missing stderr pipe"))?;
        // Poll all three together: pipe EOF is part of the budget even if the parent exits.
        // On timeout/error the future drops both pipes and kills the direct child; no blocking
        // readers or spawn_blocking jobs survive to hold up runtime shutdown.
        let (status, stdout, _) = tokio::try_join!(
            async { child.wait().await.map_err(anyhow::Error::from) },
            read_bounded(stdout),
            read_bounded(stderr)
        )?;
        if !status.success() {
            bail!("version command exited unsuccessfully ({status})");
        }
        Ok::<_, anyhow::Error>(stdout)
    };
    let output = tokio::time::timeout(PROBE_BUDGET, probe)
        .await
        .map_err(|_| {
            version_error("current version unverifiable: probe timed out after 3 seconds")
        })?
        .map_err(|error| version_error(format!("current version unverifiable: {error}")))?;
    supported_version(&output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_push_version_semver_boundaries() {
        for version in [
            "0.2.20",
            "0.2.20+build.1",
            "0.2.21",
            "0.2.21-beta.1",
            "0.3.0-beta.1",
            "1.0.0",
            "0.10.0",
            "999999999999999999999999999.0.0",
            "0.2.20\r\n",
        ] {
            assert!(supported_version(version.as_bytes()).is_ok(), "{version:?}");
        }
        for version in [
            "0.2.19",
            "0.2.9",
            "0.2.20-beta.1",
            "0.2.20-rc.1",
            "0.2.20-beta.1+build.1",
            "",
            "0.2",
            "v0.2.20",
            "okx-a2a 0.2.20",
            "00.2.20",
            "0.02.20",
            "0.2.020",
            "0.2.21-beta.01",
            "0.2.21-",
            "0.2.20+",
            "0.2.20+a+b",
            "0.2.21-a..b",
            "0.2.20\n0.2.21\n",
            "0.2.20\n\n",
            " 0.2.20",
            "0.2.20 ",
        ] {
            let error = supported_version(version.as_bytes())
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(MIN_VERSION)
                    && error.contains("npm install -g @okxweb3/a2a-node@latest"),
                "{version:?}: {error}"
            );
        }
        assert!(supported_version(b"\xff").is_err());
    }
}
