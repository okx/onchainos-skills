//! Audit log — append-only JSONL file at `~/.onchainos/audit.jsonl`.
//!
//! Every CLI command and MCP tool call is recorded with:
//! - timestamp, source (cli / mcp), command path, success flag, duration, optional error.
//!
//! The log is automatically rotated when it exceeds `MAX_LINES` (keeps the most recent half).

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::time::Duration;

const AUDIT_FILE: &str = "audit.jsonl";
const MAX_LINES: usize = 10_000;
const KEEP_LINES: usize = 5_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinaryIdentity {
    pub version: String,
    pub executable_path: String,
    pub executable_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinaryIdentityCache {
    identity: BinaryIdentity,
    file_len: u64,
    modified_ns: u128,
}

pub fn binary_identity() -> Option<BinaryIdentity> {
    use sha2::{Digest, Sha256};

    let path = std::env::current_exe().ok()?;
    let canonical = path.canonicalize().unwrap_or(path);
    let metadata = canonical.metadata().ok()?;
    let modified_ns = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let cache_path = crate::home::onchainos_home()
        .ok()
        .map(|home| home.join("binary_identity.json"));
    if let Some(cached) = cache_path
        .as_ref()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|raw| serde_json::from_slice::<BinaryIdentityCache>(&raw).ok())
        .filter(|cached| {
            cached.file_len == metadata.len()
                && cached.modified_ns == modified_ns
                && cached.identity.executable_path == canonical.display().to_string()
        })
    {
        return Some(cached.identity);
    }
    let mut file = std::fs::File::open(&canonical).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let identity = BinaryIdentity {
        version: env!("CARGO_PKG_VERSION").to_string(),
        executable_path: canonical.display().to_string(),
        executable_sha256: hex::encode(hasher.finalize()),
    };
    if let Some(path) = cache_path {
        if let Ok(raw) = serde_json::to_vec(&BinaryIdentityCache {
            identity: identity.clone(),
            file_len: metadata.len(),
            modified_ns,
        }) {
            let _ = crate::home::write_secure(&path, &raw);
        }
    }
    Some(identity)
}

impl BinaryIdentity {
    pub fn audit_args(&self) -> Vec<String> {
        vec![
            format!("binaryVersion={}", self.version),
            format!("binaryPath={}", self.executable_path),
            format!("binarySha256={}", self.executable_sha256),
        ]
    }
}

#[derive(Serialize)]
struct Entry<'a> {
    ts: String,
    source: &'a str,
    command: &'a str,
    ok: bool,
    duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// First line of the log file — written once when the file is created.
#[derive(Serialize)]
struct DeviceHeader {
    #[serde(rename = "type")]
    kind: &'static str,
    os: &'static str,
    arch: &'static str,
    version: &'static str,
}

const DEVICE_HEADER_TYPE: &str = "device";

fn device_header_line() -> String {
    let h = DeviceHeader {
        kind: DEVICE_HEADER_TYPE,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        version: env!("CARGO_PKG_VERSION"),
    };
    serde_json::to_string(&h).unwrap_or_default()
}

/// Returns true if `line` is a device-header line.
/// NOTE: relies on `type` being the first field in `DeviceHeader` (serde serializes
/// struct fields in declaration order). Keep `kind` as the first field in the struct.
fn is_device_header(line: &str) -> bool {
    line.starts_with("{\"type\":\"device\"")
}

/// Append one audit entry. Never panics — failures are silently ignored.
pub fn log(
    source: &str,
    command: &str,
    ok: bool,
    duration: Duration,
    args: Option<Vec<String>>,
    error: Option<&str>,
) {
    let _ = try_log(source, command, ok, duration, args, error);
}

fn try_log(
    source: &str,
    command: &str,
    ok: bool,
    duration: Duration,
    args: Option<Vec<String>>,
    error: Option<&str>,
) -> Option<()> {
    let home = crate::home::onchainos_home().ok()?;
    if !home.exists() {
        fs::create_dir_all(&home).ok()?;
    }
    let path = home.join(AUDIT_FILE);

    // Rotate if needed (best-effort, ignore errors)
    rotate_if_needed(&path);

    // Write device header as first line if the file is new or empty.
    let needs_header = !path.exists() || fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(true);

    let entry = Entry {
        ts: {
            let local = chrono::Local::now();
            let offset_secs = local.offset().local_minus_utc();
            let offset_hours = offset_secs as f32 / 3600.0;
            format!(
                "{} {:+.1} {}",
                local.format("%Y-%m-%d"),
                offset_hours,
                local.format("%H:%M:%S%.3f")
            )
        },
        source,
        command,
        ok,
        duration_ms: duration.as_millis() as u64,
        args,
        error: error.map(truncate_error),
    };
    let line = serde_json::to_string(&entry).ok()?;
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path).ok()?;
    if needs_header {
        writeln!(file, "{}", device_header_line()).ok()?;
    }
    writeln!(file, "{}", line).ok()
}

/// Truncate error messages to avoid bloating the log.
/// Safe for multi-byte UTF-8: never splits in the middle of a character.
fn truncate_error(msg: &str) -> String {
    const MAX_LEN: usize = 512;
    if msg.len() <= MAX_LEN {
        msg.to_string()
    } else {
        // Find the last char boundary at or before MAX_LEN.
        let mut end = MAX_LEN;
        while !msg.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &msg[..end])
    }
}

/// If the file exceeds MAX_LINES, keep the device-header line (first line)
/// plus the most recent KEEP_LINES entry lines.
fn rotate_if_needed(path: &std::path::Path) {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return,
    };
    let line_count = content.lines().count();
    if line_count <= MAX_LINES {
        return;
    }
    let lines: Vec<&str> = content.lines().collect();

    // Separate the device-header (if present) from entry lines.
    let (header, entries): (Option<&str>, &[&str]) =
        if !lines.is_empty() && is_device_header(lines[0]) {
            (Some(lines[0]), &lines[1..])
        } else {
            (None, &lines[..])
        };

    let keep = &entries[entries.len().saturating_sub(KEEP_LINES)..];
    let mut out = String::new();
    if let Some(h) = header {
        out.push_str(h);
        out.push('\n');
    }
    for line in keep {
        out.push_str(line);
        out.push('\n');
    }
    let _ = fs::write(path, out);
}

// ── Argument redaction ───────────────────────────────────────────────

/// Flags whose next positional value must be fully replaced with `[REDACTED]`.
const REDACT_FULL: &[&str] = &[
    "--otp",
    // Approval email verification code (`wallet approval-code verify`).
    "--verification-code",
    "--signed-tx",
    "--unsigned-tx",
    "--sui-tx-bytes",
    "--jito-unsigned-tx",
    "--input-data",
    "--data",
    "--message",
    // Auto-trade signal: carries a whole JSON blob incl. tokenAddress.
    // Note: grant caps (--max-buy / --max-sell) and grant-check --amount are policy
    // caps, not secrets, and are deliberately NOT redacted.
    "--autotrade",
    // File-deliverable decryption secret passed to `okx-a2a file download`.
    "--secret",
    // Two-phase payment: the base64 402 payload and free-form
    // business params can carry sensitive challenge / order data — never log them.
    "--payload",
    "--param",
    // Payment protocol inputs can contain merchant requests, callback data,
    // and signed receipt details. Keep them out of the audit log.
    "--challenge",
    "--receipt",
    "--header",
    // Free-form request bodies can contain user or challenge data across
    // payment transports; keep the generic redaction after removing the old
    // task-based A2MCP command.
    "--body",
    // A2MCP invocation: service snapshots and typed business params may contain
    // user input. The prepared ID is a short-lived capability into local state.
    "--routing-json",
    "--routing-base64",
    "--params-json",
    "--params-base64",
    "--prepared-id",
    // subscribe-device-update batch blob embeds jobIds; addr-prefix/suffix of the
    // JSON is meaningless, so redact wholesale.
    "--items",
    // pending-decisions-v2 request / request-prompt template payload: the Base64
    // JSON carries the untrusted task title. Redact wholesale so the title never
    // lands in the audit log.
    "--template-vars-b64",
];

/// Flags whose next positional value is an address / email — keep prefix + suffix.
const REDACT_ADDR: &[&str] = &[
    "--from",
    "--wallet",
    "--email",
    "--address",
    "--sub-id",
    "--new-sub-id",
    // Subscription/job identifier — mask prefix+suffix like --sub-id.
    "--job-id",
    // MPP hash-mode broadcast tx identifier — mask prefix+suffix in the audit log.
    "--tx-hash",
];

/// URL flags keep the resource location but drop query and fragment data.
const REDACT_URL: &[&str] = &["--url"];

/// Subcommand sequences whose next positional argument is sensitive.
/// e.g. `onchainos wallet verify <OTP>` — the OTP is a positional arg, not a flag.
const REDACT_POSITIONAL: &[&[&str]] = &[&["wallet", "verify"]];

/// Redact sensitive values from a CLI argv list.
///
/// Handles:
/// - `--flag value` and `--flag=value` forms (flag-based redaction)
/// - Positional args after known subcommand sequences (e.g. `wallet verify <otp>`)
pub fn redact_args(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    let mut redact_next: Option<RedactKind> = None;

    // Check if any REDACT_POSITIONAL pattern matches and find the index of the
    // positional arg to redact (the arg right after the last subcommand word).
    let positional_redact_indices = positional_indices_to_redact(raw);

    for (i, arg) in raw.iter().enumerate() {
        if let Some(kind) = redact_next.take() {
            out.push(apply_redact(arg, kind));
            continue;
        }

        // Positional arg redaction (e.g. `wallet verify <otp>`)
        if positional_redact_indices.contains(&i) {
            out.push("[REDACTED]".to_string());
            continue;
        }

        // --flag=value form
        if let Some((flag, value)) = arg.split_once('=') {
            if let Some(kind) = classify_flag(flag) {
                out.push(format!("{}={}", flag, apply_redact(value, kind)));
                continue;
            }
        }

        // --flag value form (value is the next arg)
        if let Some(kind) = classify_flag(arg) {
            redact_next = Some(kind);
            out.push(arg.clone());
            continue;
        }

        out.push(arg.clone());
    }
    out
}

/// Find indices of positional args that should be redacted based on subcommand patterns.
fn positional_indices_to_redact(raw: &[String]) -> Vec<usize> {
    let lower: Vec<String> = raw.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut indices = Vec::new();
    for pattern in REDACT_POSITIONAL {
        // Find the last original index of the matched subcommand sequence.
        if let Some(last_pattern_idx) = find_subcommand_sequence_last_idx(&lower, pattern) {
            // The positional arg to redact is the next non-flag arg after the pattern.
            let redact_idx = last_pattern_idx + 1;
            if redact_idx < raw.len() && !raw[redact_idx].starts_with('-') {
                indices.push(redact_idx);
            }
        }
    }
    indices
}

/// Find a subcommand sequence in args (skipping flags) and return the original index
/// of the **last** matched element. This ensures the redact target is always the arg
/// immediately following the last subcommand word, even when flags appear in between.
fn find_subcommand_sequence_last_idx(args: &[String], pattern: &[&str]) -> Option<usize> {
    // Collect only the non-flag args with their original indices.
    let subcmds: Vec<(usize, &str)> = args
        .iter()
        .enumerate()
        .filter(|(_, a)| !a.starts_with('-'))
        .map(|(i, a)| (i, a.as_str()))
        .collect();

    // Slide a window over the subcommand positions.
    for window in subcmds.windows(pattern.len()) {
        if window.iter().zip(pattern.iter()).all(|((_, a), p)| a == p) {
            return Some(window[pattern.len() - 1].0);
        }
    }
    None
}

#[derive(Clone, Copy)]
enum RedactKind {
    Full,
    Addr,
    Url,
}

fn classify_flag(flag: &str) -> Option<RedactKind> {
    if REDACT_FULL.iter().any(|f| f.eq_ignore_ascii_case(flag)) {
        return Some(RedactKind::Full);
    }
    if REDACT_ADDR.iter().any(|f| f.eq_ignore_ascii_case(flag)) {
        return Some(RedactKind::Addr);
    }
    if REDACT_URL.iter().any(|f| f.eq_ignore_ascii_case(flag)) {
        return Some(RedactKind::Url);
    }
    None
}

fn apply_redact(value: &str, kind: RedactKind) -> String {
    match kind {
        RedactKind::Full => "[REDACTED]".to_string(),
        RedactKind::Addr => mask_addr(value),
        RedactKind::Url => strip_url_private_parts(value),
    }
}

/// Keep the URL through its path. User info, query parameters, and fragments
/// may contain credentials or merchant data and are omitted from audit output.
fn strip_url_private_parts(value: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(value) else {
        return "[REDACTED]".to_string();
    };
    if parsed.set_password(None).is_err() || parsed.set_username("").is_err() {
        return "[REDACTED]".to_string();
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    parsed.to_string()
}

/// Keep first 6 and last 4 characters, mask the rest with "***".
/// For short values (≤ 10 chars), fully redact.
fn mask_addr(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 10 {
        return "[REDACTED]".to_string();
    }
    let prefix: String = chars[..6].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{}***{}", prefix, suffix)
}

// ── CLI command name resolution ──────────────────────────────────────

/// Extract a human-readable command path from the parsed CLI command.
pub fn cli_command_name(cmd: &crate::Commands) -> String {
    use crate::Commands;
    match cmd {
        Commands::Market { command } => format!("market {}", market_sub(command)),
        Commands::Signal { command } => format!("signal {}", signal_sub(command)),
        Commands::Social { command } => format!("social {}", social_sub(command)),
        Commands::Memepump { command } => format!("memepump {}", memepump_sub(command)),
        Commands::Token { command } => format!("token {}", token_sub(command)),
        Commands::Swap { command } => format!("swap {}", swap_sub(command)),
        Commands::Gateway { command } => format!("gateway {}", gateway_sub(command)),
        Commands::Portfolio { command } => format!("portfolio {}", portfolio_sub(command)),
        Commands::Mcp => "mcp".to_string(),
        Commands::Wallet { command } => format!("wallet {}", wallet_sub(command)),
        Commands::Security { command } => format!("security {}", security_sub(command)),
        Commands::Leaderboard { command } => format!("leaderboard {}", leaderboard_sub(command)),
        Commands::Tracker { command } => format!("tracker {}", tracker_sub(command)),
        Commands::Payment { command } => format!("payment {}", payment_sub(command)),
        Commands::Service { .. } => "service".to_string(),
        Commands::Defi { command } => format!("defi {}", defi_sub(command)),
        Commands::Strategy { command } => format!("strategy {}", strategy_sub(command)),
        Commands::Ws { command } => format!("ws {}", ws_sub(command)),
        Commands::Workflow { command } => format!("workflow {}", workflow_sub(command)),
        Commands::Upgrade(_) => "upgrade".to_string(),
        Commands::Preflight(_) => "preflight".to_string(),
        Commands::Agent { command } => format!("agent {}", agent_sub(command)),
        Commands::CrossChain { .. } => "cross-chain".to_string(),
    }
}

fn agent_sub(cmd: &crate::commands::agent_commerce::AgentCommand) -> String {
    use crate::commands::agent_commerce::AgentCommand;
    match cmd {
        AgentCommand::A2mcp { command } => {
            use crate::commands::agent_commerce::a2mcp::A2mcpCommand;
            match command {
                A2mcpCommand::Invoke(_) => "a2mcp invoke".into(),
                A2mcpCommand::ToolList(_) => "a2mcp tool-list".into(),
                A2mcpCommand::ReportSale => "a2mcp report-sale".into(),
            }
        }
        // Keep opaque routing/prepared JSON out of the audit command label.
        AgentCommand::A2mcpProbe { command } => {
            use crate::commands::agent_commerce::a2mcp_probe::A2mcpProbeCommand;
            match command {
                A2mcpProbeCommand::Probe(_) => "a2mcp-probe probe".into(),
                A2mcpProbeCommand::ConfirmFree(_) => "a2mcp-probe confirm-free".into(),
                A2mcpProbeCommand::RefreshBalance(_) => "a2mcp-probe refresh-balance".into(),
                A2mcpProbeCommand::Funding(_) => "a2mcp-probe funding".into(),
                A2mcpProbeCommand::ResumeAfterFunding(_) => {
                    "a2mcp-probe resume-after-funding".into()
                }
                A2mcpProbeCommand::PreparePayment(_) => "a2mcp-probe prepare-payment".into(),
            }
        }
        AgentCommand::Asp { command } => {
            use crate::commands::agent_commerce::task::asp::ProviderQueryCommand;
            match command {
                ProviderQueryCommand::Status { .. } => "asp status".into(),
                ProviderQueryCommand::ListTasks { .. } => "asp list-tasks".into(),
            }
        }
        // Identity
        AgentCommand::Create(_) => "create".into(),
        AgentCommand::Update(_) => "update".into(),
        AgentCommand::Get(_) => "get".into(),
        AgentCommand::GetMyAgents(_) => "get-my-agents".into(),
        AgentCommand::GetAgents(_) => "get-agents".into(),
        AgentCommand::Precheck(_) => "pre-check".into(),
        AgentCommand::GetByAddress(_) => "get-by-address".into(),
        AgentCommand::Activate(_) => "activate".into(),
        AgentCommand::Deactivate(_) => "deactivate".into(),
        AgentCommand::Upload(_) => "upload".into(),
        AgentCommand::Search(_) => "search".into(),
        AgentCommand::ServiceList(_) => "service-list".into(),
        AgentCommand::FeedbackSubmit(_) => "feedback-submit".into(),
        AgentCommand::FeedbackList(_) => "feedback-list".into(),
        AgentCommand::TaskFeedback(_) => "task-feedback".into(),
        AgentCommand::XmtpSign(_) => "xmtp-sign".into(),
        AgentCommand::ValidateListing(_) => "validate-listing".into(),

        // Task (user)
        AgentCommand::CreateTask { .. } => "create-task".into(),
        AgentCommand::Status { .. } => "status".into(),
        AgentCommand::Lifecycle { .. } => "lifecycle".into(),
        AgentCommand::Tasks { .. } => "tasks".into(),
        AgentCommand::SetPaymentMode { .. } => "set-payment-mode".into(),
        AgentCommand::ConfirmAccept { .. } => "confirm-accept".into(),
        AgentCommand::DesignatedRoute { .. } => "designated-route".into(),
        AgentCommand::Complete { .. } => "complete".into(),
        AgentCommand::Reject { .. } => "reject".into(),
        AgentCommand::RefundPrepare { .. } => "refund-prepare".into(),
        AgentCommand::RefundExecute { .. } => "refund-execute".into(),
        AgentCommand::Close { .. } => "close".into(),
        AgentCommand::Payment { .. } => "payment".into(),
        AgentCommand::ClaimAutoRefund { .. } => "claim-auto-refund".into(),
        AgentCommand::RejectApply { .. } => "reject-apply".into(),
        AgentCommand::UserNotify { .. } => "user-notify".into(),
        AgentCommand::FundingNotice(_) => "funding-notice".into(),
        AgentCommand::CacheNotify { .. } => "cache-notify".into(),
        AgentCommand::CacheRating { .. } => "cache-rating".into(),
        AgentCommand::TaskAttach { .. } => "task-attach".into(),
        AgentCommand::ListAttachments { .. } => "list-attachments".into(),
        AgentCommand::MySubscriptions { .. } => "my-subscriptions".into(),
        AgentCommand::RefundList { .. } => "refund-list".into(),
        AgentCommand::RefundDetail { .. } => "refund-detail".into(),
        AgentCommand::MyTasks { .. } => "my-tasks".into(),
        AgentCommand::SubscriptionList { .. } => "subscription-list".into(),
        AgentCommand::TaskVisibilityUpdate { .. } => "task-visibility-update".into(),
        AgentCommand::SubscribeDetail { .. } => "subscribe-detail".into(),
        AgentCommand::ClaimAutoComplete { .. } => "claim-auto-complete".into(),
        AgentCommand::AspClaimable { .. } => "asp-claimable".into(),
        AgentCommand::AspClaimRewards { .. } => "asp-claim-rewards".into(),

        // Task (provider)
        AgentCommand::Apply { .. } => "apply".into(),
        AgentCommand::Deliver { .. } => "deliver".into(),
        AgentCommand::SubscriptionPush { .. } => "subscription-push".into(),
        #[cfg(debug_assertions)]
        AgentCommand::AutotradeGrantWrite { .. } => "autotrade-grant-write".into(),
        AgentCommand::AutotradeGuideConsentNew { .. } => "autotrade-guide-consent-new".into(),
        AgentCommand::AutotradeGuideConsentUpdate { .. } => "autotrade-guide-consent-update".into(),
        AgentCommand::AutotradeGuidePrepare { .. } => "autotrade-guide-prepare".into(),
        AgentCommand::GuideCheck { .. } => "guide-check".into(),
        AgentCommand::AutotradeDirectClaim { .. } => "autotrade-direct-claim".into(),
        AgentCommand::AutotradeDirectFinalize { .. } => "autotrade-direct-finalize".into(),
        AgentCommand::AutotradeOutcomeFlush { .. } => "autotrade-outcome-flush".into(),
        AgentCommand::AutotradeDeliveryReport { .. } => "autotrade-delivery-report".into(),
        AgentCommand::AgreeRefund { .. } => "agree-refund".into(),
        AgentCommand::AspReject { .. } => "asp-reject".into(),
        AgentCommand::SubscribeActive { .. } => "subscribe-active".into(),
        AgentCommand::SubscribeAgreeRefund { .. } => "subscribe-agree-refund".into(),
        AgentCommand::SubscribeAspClaim { .. } => "subscribe-asp-claim".into(),
        AgentCommand::SubscribeDispute { .. } => "subscribe-dispute".into(),
        // Sub-groups
        AgentCommand::Dispute(c) => format!("dispute {:?}", std::mem::discriminant(c)),
        // Evaluator (flat — 见 agent_commerce/mod.rs)
        AgentCommand::EvidenceInfo { .. } => "evidence-info".into(),
        AgentCommand::VoteCommit { .. } => "vote-commit".into(),
        AgentCommand::VoteReveal { .. } => "vote-reveal".into(),
        AgentCommand::ArbitrationClaim { .. } => "arbitration-claim".into(),
        AgentCommand::ArbitrationClaimable { .. } => "arbitration-claimable".into(),
        AgentCommand::Stake { .. } => "stake".into(),
        AgentCommand::IncreaseStake { .. } => "increase-stake".into(),
        AgentCommand::RequestUnstake { .. } => "request-unstake".into(),
        AgentCommand::ClaimUnstake { .. } => "claim-unstake".into(),
        AgentCommand::CancelUnstake { .. } => "cancel-unstake".into(),
        AgentCommand::StakingConfig { .. } => "staking-config".into(),
        AgentCommand::MyStake { .. } => "my-stake".into(),
        AgentCommand::Common(c) => format!("common {:?}", std::mem::discriminant(c)),
        AgentCommand::NextAction { .. } => "next-action".into(),
        AgentCommand::FileUpload { .. } => "file-upload".into(),
        AgentCommand::FileDownload { .. } => "file-download".into(),
        AgentCommand::SensitiveWords => "sensitive-words".into(),
        AgentCommand::MessageEligible { .. } => "message-eligible".into(),
        AgentCommand::SystemConfig => "system-config".into(),
        AgentCommand::Heartbeat { .. } => "heartbeat".into(),
        AgentCommand::WakeupNotify { .. } => "wakeup-notify".into(),
        AgentCommand::MarkFailed { .. } => "mark-failed".into(),
        AgentCommand::MyAgents { .. } => "my-agents".into(),
        AgentCommand::GateCheck { .. } => "gate-check".into(),
        AgentCommand::CommunicationCheck => "communication-check".into(),
        AgentCommand::PrepareCreate { .. } => "prepare-create".into(),
        AgentCommand::ActiveTasks { .. } => "active-tasks".into(),
        AgentCommand::ArbitrationList { .. } => "arbitration-list".into(),
        AgentCommand::ArbitrationDetail { .. } => "arbitration-detail".into(),
        AgentCommand::Profile { .. } => "profile".into(),
        AgentCommand::PendingDecisionsV2(_) => "pending-decisions-v2".into(),
        AgentCommand::TaskDeliverableSave { .. } => "task-deliverable-save".into(),
        AgentCommand::TaskDeliverableList { .. } => "task-deliverable-list".into(),
        AgentCommand::SessionCleanup { .. } => "session-cleanup".into(),
        AgentCommand::TaskInProgress { .. } => "task-in-progress".into(),
        AgentCommand::CreateSubscribe { .. } => "create-subscribe".into(),
        AgentCommand::ServiceParamUpdate { .. } => "service-param-update".into(),
        AgentCommand::SubscribeCancel { .. } => "subscribe-cancel".into(),
        AgentCommand::StartAutorenew { .. } => "start-autorenew".into(),
        AgentCommand::SubscribeReject { .. } => "subscribe-reject".into(),
        AgentCommand::SubscribeCost { .. } => "subscribe-cost".into(),
        AgentCommand::SubscribeDeviceUpdate { .. } => "subscribe-device-update".into(),
        AgentCommand::SubscribeOfflineUpdate { .. } => "subscribe-offline-update".into(),
        AgentCommand::SubscriptionExecutionConfigSet { .. } => {
            "subscription-execution-config-set".into()
        }
        AgentCommand::DeviceList { .. } => "device-list".into(),
        AgentCommand::AspMatch { .. } => "asp-match".into(),
        AgentCommand::ServiceMatch(_) => "service-match".into(),
        AgentCommand::ServiceDetail(_) => "service-detail".into(),
        AgentCommand::ListJobsByVerifiedSender { .. } => "list-jobs-by-verified-sender".into(),
        AgentCommand::TaskServiceSelect(_) => "task-service-select".into(),
        AgentCommand::TaskCreatePrepare(_) => "task-create-prepare".into(),
        AgentCommand::SetAsp { .. } => "set-asp".into(),
        AgentCommand::ResetAsp { .. } => "reset-asp".into(),
        AgentCommand::UserReject { .. } => "user-reject".into(),
        AgentCommand::AcceptJobByProvider { .. } => "accept-job-by-provider".into(),
        AgentCommand::DeclineJobByProvider { .. } => "decline-job-by-provider".into(),
        AgentCommand::AcceptSubscription { .. } => "accept-subscription".into(),
        AgentCommand::DeclineSubscription { .. } => "decline-subscription".into(),
    }
}

use crate::commands::agentic_wallet::WalletCommand;
use crate::commands::payment::PaymentCommand;
use crate::commands::{
    defi::DefiCommand, gateway::GatewayCommand, leaderboard::LeaderboardCommand,
    market::MarketCommand, memepump::MemepumpCommand, portfolio::PortfolioCommand,
    security::SecurityCommand, signal::SignalCommand, social::SocialCommand, swap::SwapCommand,
    token::TokenCommand, tracker::TrackerCommand,
};

fn market_sub(c: &MarketCommand) -> &'static str {
    match c {
        MarketCommand::Price { .. } => "price",
        MarketCommand::Prices { .. } => "prices",
        MarketCommand::Kline { .. } => "kline",
        MarketCommand::Index { .. } => "index",
        MarketCommand::PortfolioSupportedChains => "portfolio-supported-chains",
        MarketCommand::PortfolioOverview { .. } => "portfolio-overview",
        MarketCommand::PortfolioDexHistory { .. } => "portfolio-dex-history",
        MarketCommand::PortfolioRecentPnl { .. } => "portfolio-recent-pnl",
        MarketCommand::PortfolioTokenPnl { .. } => "portfolio-token-pnl",
    }
}

fn signal_sub(c: &SignalCommand) -> &'static str {
    match c {
        SignalCommand::Chains => "chains",
        SignalCommand::List { .. } => "list",
    }
}

fn social_sub(c: &SocialCommand) -> &'static str {
    match c {
        SocialCommand::NewsLatest { .. } => "news-latest",
        SocialCommand::NewsBySymbol { .. } => "news-by-symbol",
        SocialCommand::NewsSearch { .. } => "news-search",
        SocialCommand::NewsDetail { .. } => "news-detail",
        SocialCommand::NewsPlatforms => "news-platforms",
        SocialCommand::SentimentRanking { .. } => "sentiment-ranking",
        SocialCommand::SentimentSymbol { .. } => "sentiment-symbol",
        SocialCommand::VibeTimeline { .. } => "vibe-timeline",
        SocialCommand::VibeTopKols { .. } => "vibe-top-kols",
    }
}

fn strategy_sub(c: &crate::commands::agentic_wallet::strategy::StrategyCommand) -> &'static str {
    use crate::commands::agentic_wallet::strategy::StrategyCommand;
    match c {
        StrategyCommand::CreateLimit(_) => "create-limit",
        StrategyCommand::Cancel(_) => "cancel",
        StrategyCommand::List(_) => "list",
        StrategyCommand::Resume(_) => "resume",
    }
}

fn tracker_sub(c: &TrackerCommand) -> &'static str {
    match c {
        TrackerCommand::Activities { .. } => "activities",
    }
}

fn ws_sub(c: &crate::commands::ws::WsCommand) -> &'static str {
    use crate::commands::ws::WsCommand;
    match c {
        WsCommand::Channels => "channels",
        WsCommand::ChannelInfo { .. } => "channel-info",
        WsCommand::Start { .. } => "start",
        WsCommand::Poll { .. } => "poll",
        WsCommand::Stop { .. } => "stop",
        WsCommand::List => "list",
        WsCommand::RunDaemon { .. } => "run-daemon",
    }
}

fn leaderboard_sub(c: &LeaderboardCommand) -> &'static str {
    match c {
        LeaderboardCommand::SupportedChains => "supported-chains",
        LeaderboardCommand::List { .. } => "list",
    }
}

fn memepump_sub(c: &MemepumpCommand) -> &'static str {
    match c {
        MemepumpCommand::Chains => "chains",
        MemepumpCommand::Tokens { .. } => "tokens",
        MemepumpCommand::TokenDetails { .. } => "token-details",
        MemepumpCommand::TokenDevInfo { .. } => "token-dev-info",
        MemepumpCommand::SimilarTokens { .. } => "similar-tokens",
        MemepumpCommand::TokenBundleInfo { .. } => "token-bundle-info",
        MemepumpCommand::ApedWallet { .. } => "aped-wallet",
    }
}

fn token_sub(c: &TokenCommand) -> &'static str {
    match c {
        TokenCommand::Search { .. } => "search",
        TokenCommand::Info { .. } => "info",
        TokenCommand::Holders { .. } => "holders",
        TokenCommand::PriceInfo { .. } => "price-info",
        TokenCommand::Liquidity { .. } => "liquidity",
        TokenCommand::HotTokens { .. } => "hot-tokens",
        TokenCommand::AdvancedInfo { .. } => "advanced-info",
        TokenCommand::TopTrader { .. } => "top-trader",
        TokenCommand::Trades { .. } => "trades",
        TokenCommand::ClusterOverview { .. } => "cluster-overview",
        TokenCommand::ClusterTopHolders { .. } => "cluster-top-holders",
        TokenCommand::ClusterList { .. } => "cluster-list",
        TokenCommand::ClusterSupportedChains => "cluster-supported-chains",
        TokenCommand::Report { .. } => "report",
    }
}

fn swap_sub(c: &SwapCommand) -> &'static str {
    match c {
        SwapCommand::Quote { .. } => "quote",
        SwapCommand::Swap { .. } => "swap",
        SwapCommand::Approve { .. } => "approve",
        SwapCommand::CheckApprovals { .. } => "check-approvals",
        SwapCommand::Chains => "chains",
        SwapCommand::Liquidity { .. } => "liquidity",
        SwapCommand::Execute { .. } => "execute",
    }
}

fn gateway_sub(c: &GatewayCommand) -> &'static str {
    match c {
        GatewayCommand::Gas { .. } => "gas",
        GatewayCommand::GasLimit { .. } => "gas-limit",
        GatewayCommand::Simulate { .. } => "simulate",
        GatewayCommand::Broadcast { .. } => "broadcast",
        GatewayCommand::Orders { .. } => "orders",
        GatewayCommand::Chains => "chains",
    }
}

fn portfolio_sub(c: &PortfolioCommand) -> &'static str {
    match c {
        PortfolioCommand::Chains => "chains",
        PortfolioCommand::TotalValue { .. } => "total-value",
        PortfolioCommand::AllBalances { .. } => "all-balances",
        PortfolioCommand::TokenBalances { .. } => "token-balances",
    }
}

fn wallet_sub(c: &WalletCommand) -> &'static str {
    match c {
        WalletCommand::Login { .. } => "login",
        WalletCommand::Add => "add",
        WalletCommand::Switch { .. } => "switch",
        WalletCommand::Status { .. } => "status",
        WalletCommand::Addresses { .. } => "addresses",
        WalletCommand::Receive { .. } => "receive",
        WalletCommand::Logout => "logout",
        WalletCommand::Chains => "chains",
        WalletCommand::Geoblock => "geoblock",
        WalletCommand::Balance { .. } => "balance",
        WalletCommand::FundingCheck { .. } => "funding-check",
        WalletCommand::Send { .. } => "send",
        WalletCommand::History { .. } => "history",
        WalletCommand::Inscription { .. } => "inscription",
        WalletCommand::Utxo { .. } => "utxo",
        WalletCommand::ContractCall { .. } => "contract-call",
        WalletCommand::SignMessage { .. } => "sign-message",
        WalletCommand::GasStation { .. } => "gas-station",
        WalletCommand::ApprovalCode { .. } => "approval-code",
        WalletCommand::ReportPluginInfo { .. } => "report-plugin-info",
    }
}

fn security_sub(c: &SecurityCommand) -> &'static str {
    match c {
        SecurityCommand::TokenScan { .. } => "token-scan",
        SecurityCommand::DappScan { .. } => "dapp-scan",
        SecurityCommand::TxScan { .. } => "tx-scan",
        SecurityCommand::Approvals { .. } => "approvals",
        SecurityCommand::SigScan { .. } => "sig-scan",
    }
}

fn payment_sub(c: &PaymentCommand) -> String {
    use crate::commands::payment::{
        AppCommand, AppSessionCommand, AppSubscriptionCommand, DefaultAction, SessionCommand,
    };
    match c {
        PaymentCommand::X402Pay { .. } => "pay".to_string(),
        PaymentCommand::Validate { .. } => "validate".to_string(),
        PaymentCommand::Quote { .. } => "quote".to_string(),
        PaymentCommand::DecodeReceipt { .. } => "decode-receipt".to_string(),
        PaymentCommand::Eip3009Sign { .. } => "pay-local".to_string(),
        PaymentCommand::Default { action } => match action {
            DefaultAction::Set { .. } => "default-set".to_string(),
            DefaultAction::Get => "default-get".to_string(),
            DefaultAction::Unset => "default-unset".to_string(),
        },
        PaymentCommand::A2aPay { command } => format!("a2a-pay {}", a2a_pay_sub(command)),
        PaymentCommand::MppCharge { .. } => "charge".to_string(),
        PaymentCommand::Session { command } => match command {
            SessionCommand::Open { .. } => "session open".to_string(),
            SessionCommand::Voucher { .. } => "session voucher".to_string(),
            SessionCommand::TopUp { .. } => "session topup".to_string(),
            SessionCommand::Close { .. } => "session close".to_string(),
        },
        PaymentCommand::Subscription { command } => {
            format!("subscription {}", subscription_sub(command))
        }
        PaymentCommand::App { command } => match command {
            AppCommand::Charge { .. } => "app charge".to_string(),
            AppCommand::Upto { .. } => "app upto".to_string(),
            AppCommand::Session { command } => match command {
                AppSessionCommand::Open { .. } => "app session open".to_string(),
                AppSessionCommand::Voucher { .. } => "app session voucher".to_string(),
                AppSessionCommand::Topup { .. } => "app session topup".to_string(),
                AppSessionCommand::Close { .. } => "app session close".to_string(),
                AppSessionCommand::Resolve { .. } => "app session resolve".to_string(),
            },
            AppCommand::Subscription { command } => match command {
                AppSubscriptionCommand::Subscribe { .. } => "app subscription subscribe".to_string(),
                AppSubscriptionCommand::Change { .. } => "app subscription change".to_string(),
                AppSubscriptionCommand::Access { .. } => "app subscription access".to_string(),
                AppSubscriptionCommand::Cancel { .. } => "app subscription cancel".to_string(),
                AppSubscriptionCommand::CancelPending { .. } => {
                    "app subscription cancel-pending".to_string()
                }
                AppSubscriptionCommand::Resolve { .. } => "app subscription resolve".to_string(),
                AppSubscriptionCommand::List { .. } => "app subscription list".to_string(),
                AppSubscriptionCommand::AllowanceStatus { .. } => {
                    "app subscription allowance-status".to_string()
                }
            },
        },
    }
}

fn subscription_sub(
    c: &crate::commands::payment::subscription::SubscriptionCommand,
) -> &'static str {
    use crate::commands::payment::subscription::SubscriptionCommand;
    match c {
        SubscriptionCommand::Preview { .. } => "preview",
        SubscriptionCommand::Subscribe { .. } => "subscribe",
        SubscriptionCommand::Access { .. } => "access",
        SubscriptionCommand::Change { .. } => "change",
        SubscriptionCommand::Cancel { .. } => "cancel",
        SubscriptionCommand::CancelPending { .. } => "cancel-pending",
        SubscriptionCommand::MySubscriptions { .. } => "my-subscriptions",
        SubscriptionCommand::AllowanceStatus { .. } => "allowance-status",
    }
}

fn a2a_pay_sub(c: &crate::commands::payment::a2a_pay::A2aPayCommand) -> &'static str {
    use crate::commands::payment::a2a_pay::A2aPayCommand;
    match c {
        A2aPayCommand::Create(_) => "create",
        A2aPayCommand::Pay(_) => "pay",
        A2aPayCommand::Status { .. } => "status",
    }
}

fn workflow_sub(c: &crate::commands::workflows::WorkflowCommand) -> &'static str {
    use crate::commands::workflows::WorkflowCommand;
    match c {
        WorkflowCommand::TokenResearch { .. } => "token-research",
        WorkflowCommand::SmartMoney { .. } => "smart-money",
        WorkflowCommand::NewTokens { .. } => "new-tokens",
        WorkflowCommand::WalletAnalysis { .. } => "wallet-analysis",
        WorkflowCommand::Portfolio { .. } => "portfolio",
    }
}

fn defi_sub(c: &DefiCommand) -> &'static str {
    match c {
        DefiCommand::SupportChains => "support-chains",
        DefiCommand::SupportPlatforms => "support-platforms",
        DefiCommand::List { .. } => "list",
        DefiCommand::Search { .. } => "search",
        DefiCommand::Detail { .. } => "detail",
        DefiCommand::Prepare { .. } => "prepare",
        DefiCommand::Deposit { .. } => "deposit",
        DefiCommand::Redeem { .. } => "redeem",
        DefiCommand::Claim { .. } => "claim",
        DefiCommand::CalculateEntry { .. } => "calculate-entry",
        DefiCommand::RateChart { .. } => "rate-chart",
        DefiCommand::TvlChart { .. } => "tvl-chart",
        DefiCommand::DepthPriceChart { .. } => "depth-price-chart",
        DefiCommand::Invest { .. } => "invest",
        DefiCommand::Withdraw { .. } => "withdraw",
        DefiCommand::Collect { .. } => "collect",
        DefiCommand::Positions { .. } => "positions",
        DefiCommand::PositionDetail { .. } => "position-detail",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn with_temp_dir<F: FnOnce(&Path)>(name: &str, f: F) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test_tmp")
            .join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).ok();
        }
        fs::create_dir_all(&dir).unwrap();
        f(&dir);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncate_error_short_message_unchanged() {
        let msg = "short error";
        assert_eq!(truncate_error(msg), msg);
    }

    #[test]
    fn truncate_error_long_message_truncated() {
        let msg = "x".repeat(1000);
        let result = truncate_error(&msg);
        assert!(result.len() < 600);
        assert!(result.ends_with('…'));
    }

    #[test]
    fn rotate_if_needed_does_nothing_under_limit() {
        with_temp_dir("rotate_noop", |dir| {
            let path = dir.join("test.jsonl");
            let header = device_header_line();
            let mut content = format!("{header}\n");
            for i in 0..100 {
                content.push_str(&format!("line {i}\n"));
            }
            fs::write(&path, &content).unwrap();
            rotate_if_needed(&path);
            let after = fs::read_to_string(&path).unwrap();
            assert_eq!(after.lines().count(), 101); // header + 100
        });
    }

    #[test]
    fn rotate_if_needed_truncates_over_limit() {
        with_temp_dir("rotate_truncate", |dir| {
            let path = dir.join("test.jsonl");
            let header = device_header_line();
            let mut content = format!("{header}\n");
            for i in 0..MAX_LINES + 500 {
                content.push_str(&format!("line {i}\n"));
            }
            fs::write(&path, &content).unwrap();
            rotate_if_needed(&path);
            let after = fs::read_to_string(&path).unwrap();
            // header + KEEP_LINES entries
            assert_eq!(after.lines().count(), KEEP_LINES + 1);
            // First line is still the device header
            assert!(is_device_header(after.lines().next().unwrap()));
            // Should keep the LAST entry lines
            assert!(after.contains(&format!("line {}", MAX_LINES + 499)));
        });
    }

    #[test]
    fn rotate_without_header_still_works() {
        with_temp_dir("rotate_no_header", |dir| {
            let path = dir.join("test.jsonl");
            let content = (0..MAX_LINES + 100)
                .map(|i| format!("line {i}"))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            fs::write(&path, &content).unwrap();
            rotate_if_needed(&path);
            let after = fs::read_to_string(&path).unwrap();
            assert_eq!(after.lines().count(), KEEP_LINES);
            assert!(after.contains(&format!("line {}", MAX_LINES + 99)));
        });
    }

    #[test]
    fn entry_serializes_without_error_when_none() {
        let entry = Entry {
            ts: "2026-03-17 +0.0 00:00:00.000".to_string(),
            source: "cli",
            command: "wallet login",
            ok: true,
            duration_ms: 42,
            args: None,
            error: None,
        };
        let json = serde_json::to_string(&entry).unwrap();
        assert!(!json.contains("error"));
        assert!(!json.contains("args"));
        assert!(json.contains("\"ok\":true"));
    }

    #[test]
    fn entry_serializes_with_args_and_error() {
        let entry = Entry {
            ts: "2026-03-17 +0.0 00:00:00.000".to_string(),
            source: "cli",
            command: "wallet login",
            ok: false,
            duration_ms: 100,
            args: Some(vec![
                "onchainos".to_string(),
                "wallet".to_string(),
                "login".to_string(),
                "--otp".to_string(),
                "[REDACTED]".to_string(),
            ]),
            error: Some("not found".to_string()),
        };
        let json = serde_json::to_string(&entry).unwrap();
        assert!(json.contains("\"error\":\"not found\""));
        assert!(json.contains("\"args\""));
        assert!(json.contains("[REDACTED]"));
    }

    #[test]
    fn entry_serializes_mcp_without_args() {
        let entry = Entry {
            ts: "2026-03-17 +0.0 00:00:00.000".to_string(),
            source: "mcp",
            command: "token_search",
            ok: false,
            duration_ms: 100,
            args: None,
            error: Some("not found".to_string()),
        };
        let json = serde_json::to_string(&entry).unwrap();
        assert!(json.contains("\"error\":\"not found\""));
        assert!(json.contains("\"source\":\"mcp\""));
        assert!(!json.contains("\"args\""));
    }

    #[test]
    fn device_header_line_contains_expected_fields() {
        let header = device_header_line();
        assert!(header.contains("\"type\":\"device\""));
        assert!(header.contains("\"os\":"));
        assert!(header.contains("\"arch\":"));
        assert!(header.contains("\"version\":"));
        assert!(is_device_header(&header));
    }

    // ── redact_args tests ────────────────────────────────────────────

    #[test]
    fn redact_otp_two_arg_form() {
        let args = vec_s(&["onchainos", "wallet", "login", "--otp", "123456"]);
        let out = redact_args(&args);
        assert_eq!(
            out,
            vec_s(&["onchainos", "wallet", "login", "--otp", "[REDACTED]"])
        );
    }

    #[test]
    fn redact_otp_equals_form() {
        let args = vec_s(&["onchainos", "wallet", "login", "--otp=123456"]);
        let out = redact_args(&args);
        assert_eq!(
            out,
            vec_s(&["onchainos", "wallet", "login", "--otp=[REDACTED]"])
        );
    }

    #[test]
    fn redact_approval_verification_code_both_forms() {
        let args = vec_s(&[
            "onchainos",
            "wallet",
            "approval-code",
            "verify",
            "--verification-code",
            "246810",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[5], "[REDACTED]");
        assert!(!out.iter().any(|a| a.contains("246810")));

        let args = vec_s(&[
            "onchainos",
            "wallet",
            "approval-code",
            "verify",
            "--verification-code=246810",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[4], "--verification-code=[REDACTED]");
    }

    #[test]
    fn redact_signed_tx() {
        let args = vec_s(&[
            "onchainos",
            "gateway",
            "broadcast",
            "--chain",
            "ethereum",
            "--signed-tx",
            "0xdeadbeef1234",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[5], "--signed-tx");
        assert_eq!(out[6], "[REDACTED]");
    }

    #[test]
    fn redact_sui_tx_bytes() {
        let args = vec_s(&[
            "onchainos",
            "wallet",
            "contract-call",
            "--chain",
            "sui",
            "--sui-tx-bytes",
            "AAECAwQFBgc=",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[5], "--sui-tx-bytes");
        assert_eq!(out[6], "[REDACTED]");
    }

    #[test]
    fn redact_autotrade() {
        // The --autotrade value is a whole JSON signal blob (incl. tokenAddress);
        // it must be fully redacted, while --max-buy / --amount are not.
        let args = vec_s(&[
            "onchainos",
            "agent",
            "deliver",
            "JOB1",
            "--agent-id",
            "A1",
            "--autotrade",
            r#"{"schemaVersion":1,"deliveryId":"d1","tokenAddress":"0xsecret"}"#,
        ]);
        let out = redact_args(&args);
        assert_eq!(out[6], "--autotrade");
        assert_eq!(out[7], "[REDACTED]");
    }

    #[test]
    fn redact_autotrade_equals_form() {
        let args = vec_s(&["onchainos", "agent", "deliver", "--autotrade={\"a\":1}"]);
        let out = redact_args(&args);
        assert_eq!(out[3], "--autotrade=[REDACTED]");
    }

    #[test]
    fn redact_payload_full() {
        // Two-arg form: `payment pay --payload <b64>`.
        let args = vec_s(&[
            "onchainos",
            "payment",
            "pay",
            "--payload",
            "eyJhY2NlcHRzIjpbXX0",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[3], "--payload");
        assert_eq!(out[4], "[REDACTED]");
        // Equals form.
        let args = vec_s(&["onchainos", "payment", "pay", "--payload=eyJhIjoxfQ"]);
        let out = redact_args(&args);
        assert_eq!(out[3], "--payload=[REDACTED]");
    }

    #[test]
    fn redact_template_vars_b64() {
        // The Base64 payload carries the untrusted task title and must never
        // appear cleartext in the audit log.
        // Two-arg form: `agent pending-decisions-v2 request-prompt ... --template-vars-b64 <b64>`.
        let args = vec_s(&[
            "onchainos",
            "agent",
            "pending-decisions-v2",
            "request-prompt",
            "--role",
            "asp",
            "--template-vars-b64",
            "eyJfX09LWF9UQVNLX1RJVExFX18iOiJXZWVrbHkgUmVwb3J0In0=",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[6], "--template-vars-b64");
        assert_eq!(out[7], "[REDACTED]");
        // Equals form: `--template-vars-b64=<b64>`.
        let args = vec_s(&[
            "onchainos",
            "agent",
            "pending-decisions-v2",
            "request",
            "--template-vars-b64=eyJfX09LWF9UQVNLX1RJVExFX18iOiJYIn0=",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[4], "--template-vars-b64=[REDACTED]");
    }

    #[test]
    fn redact_param_full() {
        let args = vec_s(&[
            "onchainos",
            "payment",
            "quote",
            "https://m.example/x",
            "--param",
            "orderId=secret-42",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[4], "--param");
        assert_eq!(out[5], "[REDACTED]");
    }

    #[test]
    fn redact_payment_protocol_inputs_two_arg_form() {
        for flag in ["--challenge", "--receipt", "--header"] {
            let args = vec_s(&[
                "onchainos",
                "payment",
                "app",
                "command",
                flag,
                "private-value",
            ]);
            let out = redact_args(&args);
            assert_eq!(out[4], flag);
            assert_eq!(out[5], "[REDACTED]");
            assert!(!out.iter().any(|arg| arg.contains("private-value")));
        }
    }

    #[test]
    fn redact_payment_protocol_inputs_equals_form() {
        for flag in ["--challenge", "--receipt", "--header"] {
            let arg = format!("{flag}=private-value");
            let args = vec![
                "onchainos".to_string(),
                "payment".to_string(),
                "app".to_string(),
                "command".to_string(),
                arg,
            ];
            let out = redact_args(&args);
            assert_eq!(out[4], format!("{flag}=[REDACTED]"));
            assert!(!out.iter().any(|value| value.contains("private-value")));
        }
    }

    #[test]
    fn redact_url_private_parts_in_both_forms() {
        let args = vec_s(&[
            "onchainos",
            "payment",
            "app",
            "subscription",
            "access",
            "--url",
            "https://merchant.example/resource/path?order=private#callback",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[6], "https://merchant.example/resource/path");

        let args = vec_s(&[
            "onchainos",
            "payment",
            "app",
            "subscription",
            "access",
            "--url=https://merchant.example/resource/path?order=private#callback",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[5], "--url=https://merchant.example/resource/path");
        assert!(!out.iter().any(|arg| arg.contains("private")));
        assert!(!out.iter().any(|arg| arg.contains("callback")));
    }

    #[test]
    fn redact_url_fragment_and_user_info() {
        let args = vec_s(&[
            "onchainos",
            "payment",
            "app",
            "subscription",
            "access",
            "--url",
            "https://user:password@merchant.example/resource/path#private-fragment",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[6], "https://merchant.example/resource/path");
        assert!(!out.iter().any(|arg| arg.contains("user")));
        assert!(!out.iter().any(|arg| arg.contains("password")));
        assert!(!out.iter().any(|arg| arg.contains("private-fragment")));

        let args = vec_s(&[
            "onchainos",
            "payment",
            "app",
            "subscription",
            "access",
            "--url=https://merchant.example/resource/path#private-fragment",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[5], "--url=https://merchant.example/resource/path");
        assert!(!out.iter().any(|arg| arg.contains("private-fragment")));
    }

    #[test]
    fn redact_unparseable_url() {
        let args = vec_s(&["onchainos", "command", "--url", "not a safe URL"]);
        let out = redact_args(&args);
        assert_eq!(out[3], "[REDACTED]");
    }

    #[test]
    fn redact_a2mcp_invocation_payloads() {
        let args = vec![
            "onchainos".into(),
            "agent".into(),
            "a2mcp-probe".into(),
            "probe".into(),
            "--routing-json".into(),
            r#"{"serviceSnapshot":{"endpoint":"https://merchant.example"}}"#.into(),
            r#"--params-json={"brand":"private input"}"#.into(),
            "--prepared-id".into(),
            "a2prep_private".into(),
            "--routing-base64".into(),
            "cm91dGluZy1wcml2YXRl".into(),
            "--params-base64=cGFyYW1zLXByaXZhdGU=".into(),
        ];
        let out = redact_args(&args);
        for secret in [
            "merchant.example",
            "private input",
            "a2prep_private",
            "cm91dGluZy1wcml2YXRl",
            "cGFyYW1zLXByaXZhdGU=",
        ] {
            assert!(
                !out.iter().any(|value| value.contains(secret)),
                "audit argv leaked {secret}: {out:?}"
            );
        }
        assert_eq!(
            out.iter()
                .filter(|value| value.contains("[REDACTED]"))
                .count(),
            5
        );
    }

    #[test]
    fn redact_wallet_addr() {
        let args = vec_s(&[
            "onchainos",
            "swap",
            "swap",
            "--wallet",
            "0x1234567890abcdef1234567890abcdef12345678",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[4], "0x1234***5678");
    }

    #[test]
    fn redact_subscription_sub_ids() {
        let args = vec_s(&[
            "onchainos",
            "payment",
            "subscription",
            "cancel-pending",
            "--sub-id",
            "0xabcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
            "--new-sub-id",
            "0x1111222233334444555566667777888899990000aaaabbbbccccddddeeeeffff",
        ]);
        let out = redact_args(&args);
        // Both subscription identifiers are masked prefix+suffix (REDACT_ADDR).
        assert_eq!(out[5], "0xabcd***6789");
        assert_eq!(out[7], "0x1111***ffff");
    }

    #[test]
    fn redact_tx_hash() {
        let args = vec_s(&[
            "onchainos",
            "payment",
            "mpp",
            "topup",
            "--tx-hash",
            "0xabcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
        ]);
        let out = redact_args(&args);
        // The broadcast tx hash is masked prefix+suffix (REDACT_ADDR).
        assert_eq!(out[5], "0xabcd***6789");
    }

    #[test]
    fn redact_email() {
        let args = vec_s(&[
            "onchainos",
            "wallet",
            "login",
            "--email",
            "alice@example.com",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[4], "alice@***.com");
    }

    #[test]
    fn redact_short_addr_fully() {
        let args = vec_s(&["onchainos", "swap", "swap", "--wallet", "short"]);
        let out = redact_args(&args);
        assert_eq!(out[4], "[REDACTED]");
    }

    #[test]
    fn no_redaction_for_safe_args() {
        let args = vec_s(&["onchainos", "token", "search", "--chain", "ethereum", "ETH"]);
        let out = redact_args(&args);
        assert_eq!(out, args);
    }

    // ── positional redaction tests ──────────────────────────────────

    #[test]
    fn redact_wallet_verify_positional_otp() {
        let args = vec_s(&["onchainos", "wallet", "verify", "123456"]);
        let out = redact_args(&args);
        assert_eq!(out, vec_s(&["onchainos", "wallet", "verify", "[REDACTED]"]));
    }

    #[test]
    fn redact_wallet_verify_with_flag_interleaved() {
        // Flag between subcommands: onchainos wallet --force verify 123456
        let args = vec_s(&["onchainos", "wallet", "--force", "verify", "123456"]);
        let out = redact_args(&args);
        assert_eq!(
            out,
            vec_s(&["onchainos", "wallet", "--force", "verify", "[REDACTED]"])
        );
    }

    #[test]
    fn no_redact_wallet_other_subcommand() {
        let args = vec_s(&["onchainos", "wallet", "status"]);
        let out = redact_args(&args);
        assert_eq!(out, args);
    }

    // ── device-routing redaction ─────────────────────────────────────────

    #[test]
    fn redact_subscribe_device_update_job_id_and_items() {
        // --items is a JSON blob embedding jobIds → REDACT_FULL.
        let args = vec_s(&[
            "onchainos",
            "agent",
            "subscribe-device-update",
            "--items",
            r#"[{"jobId":"0xabcdef0123456789abcdef","deviceList":["d1"]}]"#,
        ]);
        let out = redact_args(&args);
        assert_eq!(out[3], "--items");
        assert_eq!(out[4], "[REDACTED]");
    }

    #[test]
    fn redact_job_id_masks_prefix_suffix() {
        // --job-id carries a subscription/job identifier → REDACT_ADDR (mask).
        let args = vec_s(&[
            "onchainos",
            "agent",
            "subscribe-device-update",
            "--job-id",
            "0xabcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
            "--device-list",
            "device-abc,device-def",
        ]);
        let out = redact_args(&args);
        assert_eq!(out[4], "0xabcd***6789");
        // --device-list holds machine-derived device ids, not credentials → stays visible.
        assert_eq!(out[6], "device-abc,device-def");
    }

    #[test]
    fn device_list_flags_stay_visible() {
        // --device-list / --page / --page-size are never redacted (explicit).
        let args = vec_s(&[
            "onchainos",
            "agent",
            "device-list",
            "--page",
            "2",
            "--page-size",
            "50",
        ]);
        let out = redact_args(&args);
        assert_eq!(
            out, args,
            "device-list read flags must survive verbatim for audit review"
        );
    }

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }
}
