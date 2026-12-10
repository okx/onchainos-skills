use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;
use tokio::time::{interval, sleep, timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use super::store::{append_events, write_pid, write_status};
use super::types::{channel_pattern, ChannelPattern, WatchConfig, WatchEnv};

const HEARTBEAT_SECS: u64 = 25;
const PONG_TIMEOUT_SECS: u64 = 10;
const RECONNECT_DELAY_SECS: u64 = 3;
const MAX_RECONNECT_ATTEMPTS: u32 = 20;

pub struct Credentials {
    api_key: String,
    secret_key: String,
    passphrase: String,
}

impl Credentials {
    pub fn from_watch_env(env: &WatchEnv) -> Result<Self> {
        match env {
            WatchEnv::Pre => Ok(Self {
                api_key: std::env::var("OKX_PRE_API_KEY")
                    .map_err(|_| anyhow::anyhow!("OKX_PRE_API_KEY is not set"))?,
                secret_key: std::env::var("OKX_PRE_SECRET_KEY")
                    .map_err(|_| anyhow::anyhow!("OKX_PRE_SECRET_KEY is not set"))?,
                passphrase: std::env::var("OKX_PRE_PASSPHRASE")
                    .map_err(|_| anyhow::anyhow!("OKX_PRE_PASSPHRASE is not set"))?,
            }),
            WatchEnv::Prod => Ok(Self {
                api_key: std::env::var("OKX_PROD_API_KEY")
                    .map_err(|_| anyhow::anyhow!("OKX_PROD_API_KEY is not set"))?,
                secret_key: std::env::var("OKX_PROD_SECRET_KEY")
                    .map_err(|_| anyhow::anyhow!("OKX_PROD_SECRET_KEY is not set"))?,
                passphrase: std::env::var("OKX_PROD_PASSPHRASE")
                    .map_err(|_| anyhow::anyhow!("OKX_PROD_PASSPHRASE is not set"))?,
            }),
        }
    }

    fn sign(&self, timestamp: &str) -> String {
        let prehash = format!("{}GET/users/self/verify", timestamp);
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret_key.as_bytes())
            .expect("HMAC accepts any key length");
        mac.update(prehash.as_bytes());
        base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
    }

    fn login_msg(&self) -> String {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
            .to_string();
        let sign = self.sign(&ts);
        serde_json::json!({
            "op": "login",
            "args": [{
                "apiKey": self.api_key,
                "passphrase": self.passphrase,
                "timestamp": ts,
                "sign": sign,
            }]
        })
        .to_string()
    }
}

/// Load the persisted `WatchConfig` from `dir/config.json`.
///
/// On a read or parse failure the config is treated as corrupt: a
/// `config_corrupt` status is written via [`write_status`] so `ws poll`/`ws
/// list` surface the fault, and an `Err` is returned. The daemon must NOT
/// silently substitute a default config — doing so would resubscribe to the
/// wrong channels and mask on-disk corruption (spec §3 / §8.5 #11).
fn load_daemon_config(dir: &Path) -> Result<WatchConfig> {
    super::stop::validate_session_files(dir)?;
    let path = dir.join("config.json");
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read watch config: {}", path.display()))?;
    match serde_json::from_str::<WatchConfig>(&raw) {
        Ok(config) => {
            super::stop::validate_config(&config)?;
            Ok(config)
        }
        Err(e) => {
            let _ = write_status(dir, "config_corrupt", Some("config_corrupt"));
            Err(anyhow::anyhow!(
                "watch config is corrupt ({}): {}",
                path.display(),
                e
            ))
        }
    }
}

/// Entry point for the daemon process. Runs until stopped.
///
/// Validate the session and configuration before writing process state.
/// The caller supplies `dir` from `watch_dir(id)`.
pub async fn run_daemon(id: &str, dir: &Path) -> Result<()> {
    super::stop::validate_id(id)?;
    let config = load_daemon_config(dir)?;
    write_pid(dir, std::process::id())?;
    write_status(dir, "running", None)?;

    // Heartbeat writer: every 10s overwrite status so poll can detect crashes.
    // Also checks idle timeout — signals main loop to exit gracefully.
    let heartbeat_active = Arc::new(AtomicBool::new(true));
    let heartbeat_active_clone = Arc::clone(&heartbeat_active);
    let idle_expired = Arc::new(AtomicBool::new(false));
    let idle_expired_clone = Arc::clone(&idle_expired);
    let dir_owned = dir.to_path_buf();
    let idle_timeout_ms = config.idle_timeout_ms;
    let created_at = config.created_at;
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(10));
        loop {
            ticker.tick().await;
            if heartbeat_active_clone.load(Ordering::Relaxed) {
                let _ = write_status(&dir_owned, "running", None);
            }
            // Idle timeout check — signal main loop instead of process::exit
            if idle_timeout_ms > 0 {
                let last_activity = super::store::last_poll_time(&dir_owned).unwrap_or(created_at);
                if super::store::now_ms().saturating_sub(last_activity) > idle_timeout_ms {
                    let _ = write_status(&dir_owned, "stopped", Some("idle_timeout"));
                    idle_expired_clone.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
    });
    let ws_url = crate::endpoints::dex_ws_url(matches!(config.env, WatchEnv::Pre));
    let creds = match Credentials::from_watch_env(&config.env) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[watch daemon] credentials error: {}", e);
            write_status(dir, "stopped", Some(&format!("credentials:{}", e)))?;
            return Err(e);
        }
    };

    let mut attempts = 0u32;
    loop {
        heartbeat_active.store(true, Ordering::Relaxed);
        match connect_and_stream(dir, ws_url, &creds, &config, &idle_expired).await {
            Ok(reason) => {
                heartbeat_active.store(false, Ordering::Relaxed);
                attempts = 0; // reset after successful session
                eprintln!("[watch daemon] disconnected: {}", reason);
                if reason == "stopped" || reason == "idle_timeout" {
                    write_status(dir, "stopped", Some(&reason))?;
                    return Ok(());
                }
                write_status(dir, "disconnected", Some(&reason))?;
            }
            Err(e) => {
                heartbeat_active.store(false, Ordering::Relaxed);
                eprintln!("[watch daemon] error: {}", e);
                write_status(dir, "disconnected", Some(&format!("error:{}", e)))?;
            }
        }

        // Check idle timeout signal before reconnecting
        if idle_expired.load(Ordering::Relaxed) {
            eprintln!("[watch daemon] idle timeout reached, shutting down");
            return Ok(());
        }

        attempts += 1;
        if attempts >= MAX_RECONNECT_ATTEMPTS {
            write_status(dir, "stopped", Some("max_reconnect_reached"))?;
            return Ok(());
        }

        write_status(dir, "reconnecting", None)?;
        sleep(Duration::from_secs(RECONNECT_DELAY_SECS)).await;
    }
}

/// Connect to WS, login, subscribe, stream events. Returns a reason string on clean exit.
async fn connect_and_stream(
    dir: &Path,
    ws_url: &str,
    creds: &Credentials,
    config: &WatchConfig,
    idle_expired: &AtomicBool,
) -> Result<String> {
    let (mut ws, _): (WsStream, _) = connect_async(ws_url).await?;

    // Login
    ws.send(Message::Text(creds.login_msg().into())).await?;
    wait_for_login_ack(&mut ws).await?;

    // Build subscribe args per channel pattern
    let args: Vec<serde_json::Value> = config
        .channels
        .iter()
        .flat_map(|ch| -> Vec<serde_json::Value> {
            match channel_pattern(ch) {
                ChannelPattern::Global => {
                    vec![serde_json::json!({ "channel": ch })]
                }
                ChannelPattern::PerWallet => config
                    .wallet_addresses
                    .iter()
                    .map(|addr| serde_json::json!({ "channel": ch, "walletAddress": addr }))
                    .collect(),
                ChannelPattern::PerToken => config
                    .token_pairs
                    .iter()
                    .map(|tp| {
                        serde_json::json!({
                            "channel": ch,
                            "chainIndex": tp.chain_index,
                            "tokenContractAddress": tp.token_contract_address
                        })
                    })
                    .collect(),
                ChannelPattern::PerChain => config
                    .chain_indexes
                    .iter()
                    .map(|ci| serde_json::json!({ "channel": ch, "chainIndex": ci }))
                    .collect(),
            }
        })
        .collect();

    let ack_count = args.len();
    let sub_msg = serde_json::json!({ "op": "subscribe", "args": args });
    ws.send(Message::Text(sub_msg.to_string().into())).await?;

    // Wait for one ACK per subscription arg
    wait_for_subscribe_acks(&mut ws, ack_count).await?;
    write_status(dir, "running", None)?;

    let mut heartbeat = interval(Duration::from_secs(HEARTBEAT_SECS));
    heartbeat.tick().await; // consume immediate first tick

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if idle_expired.load(Ordering::Relaxed) {
                    return Ok("idle_timeout".to_string());
                }
                ws.send(Message::Text("ping".to_string().into())).await?;
                match timeout(Duration::from_secs(PONG_TIMEOUT_SECS), recv_pong(&mut ws, dir)).await {
                    Ok(Ok(_)) => {}
                    _ => return Err(anyhow::anyhow!("ping_timeout")),
                }
            }

            msg = ws.next() => {
                match msg {
                    None => return Err(anyhow::anyhow!("connection_closed")),
                    Some(Err(e)) => return Err(e.into()),
                    Some(Ok(Message::Text(text))) => {
                        if text.trim() == "pong" {
                            continue;
                        }
                        if let Some(reason) = check_notice(&text) {
                            return Ok(reason);
                        }
                        if let Ok(push) = serde_json::from_str::<WsPush>(&text) {
                            append_push_events(dir, push)?;
                        }
                    }
                    Some(Ok(Message::Close(_))) => {
                        return Err(anyhow::anyhow!("server_closed"));
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn wait_for_login_ack(ws: &mut WsStream) -> Result<()> {
    timeout(Duration::from_secs(10), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                        if let Some(result) = login_event_result(&v) {
                            return result;
                        }
                    }
                }
                Some(Err(e)) => return Err(e.into()),
                None => return Err(anyhow::anyhow!("connection closed during login")),
                _ => {}
            }
        }
    })
    .await
    .unwrap_or(Err(anyhow::anyhow!("login ack timeout")))
}

fn login_event_result(value: &serde_json::Value) -> Option<Result<()>> {
    let event = value.get("event").and_then(|event| event.as_str())?;
    if event != "login" && event != "error" {
        return None;
    }

    let code = value
        .get("code")
        .and_then(|code| code.as_str())
        .unwrap_or("-1");
    if event == "login" && code == "0" {
        return Some(Ok(()));
    }

    let message = value
        .get("msg")
        .and_then(|message| message.as_str())
        .unwrap_or("unknown");
    Some(Err(anyhow::anyhow!("login error {}: {}", code, message)))
}

/// Wait for `count` subscribe ACKs (one per subscription arg).
async fn wait_for_subscribe_acks(ws: &mut WsStream, count: usize) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    timeout(Duration::from_secs(10), async {
        let mut acked = 0usize;
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                        match v.get("event").and_then(|e| e.as_str()) {
                            Some("subscribe") => {
                                acked += 1;
                                if acked >= count {
                                    return Ok(());
                                }
                            }
                            Some("error") => {
                                let msg =
                                    v.get("msg").and_then(|m| m.as_str()).unwrap_or("unknown");
                                return Err(anyhow::anyhow!("subscribe error: {}", msg));
                            }
                            _ => {}
                        }
                    }
                }
                Some(Err(e)) => return Err(e.into()),
                None => return Err(anyhow::anyhow!("connection closed during subscribe")),
                _ => {}
            }
        }
    })
    .await
    .unwrap_or(Err(anyhow::anyhow!("subscribe ack timeout")))
}

/// Wait for the server's "pong" reply. Any push data frames received while
/// waiting are processed normally so they are not lost.
async fn recv_pong(ws: &mut WsStream, dir: &Path) -> Result<()> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) if text.trim() == "pong" => return Ok(()),
            Some(Ok(Message::Text(text))) => {
                // Push data arrived while waiting for pong — process it to avoid data loss.
                if let Ok(push) = serde_json::from_str::<WsPush>(&text) {
                    append_push_events(dir, push)?;
                }
            }
            Some(Err(e)) => return Err(e.into()),
            None => return Err(anyhow::anyhow!("connection closed")),
            _ => {}
        }
    }
}

fn append_push_events(dir: &Path, mut push: WsPush) -> Result<()> {
    for event in &mut push.data {
        crate::token_metadata::truncate(event);
    }
    append_events(dir, &push.arg.channel, &push.data)
}

fn check_notice(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if v.get("event")?.as_str()? == "notice" {
        Some("service_upgrade".to_string())
    } else {
        None
    }
}

#[derive(Deserialize)]
struct WsPush {
    arg: WsPushArg,
    data: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct WsPushArg {
    channel: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_error_event_is_reported_immediately() {
        let value = serde_json::json!({
            "event": "error",
            "code": "60009",
            "msg": "Login failed.",
            "connId": "a4d3ae55"
        });

        let error = login_event_result(&value)
            .expect("login error event must be handled")
            .expect_err("login error event must fail");

        assert_eq!(error.to_string(), "login error 60009: Login failed.");
    }

    /// Create a unique empty temp directory under `target/test_tmp/watch_daemon/`.
    fn test_dir(name: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test_tmp")
            .join("watch_daemon")
            .join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).ok();
        }
        fs::create_dir_all(&dir).ok();
        dir
    }

    fn valid_config_json() -> String {
        serde_json::json!({
            "channels": ["kol_smartmoney-tracker-activity"],
            "wallet_addresses": [],
            "token_pairs": [],
            "chain_indexes": [],
            "env": "prod",
            "created_at": 0,
            "idle_timeout_ms": 60000
        })
        .to_string()
    }

    #[test]
    fn corrupt_config_writes_config_corrupt_status_and_returns_err() {
        let dir = test_dir("corrupt_config");
        // Non-JSON garbage → serde_json parse failure.
        fs::write(dir.join("config.json"), "{ this is not valid json ]").unwrap();

        let result = load_daemon_config(&dir);
        assert!(result.is_err(), "corrupt config must return Err");

        // The `config_corrupt` status must have been written so poll/list surface it.
        let status = fs::read_to_string(dir.join("status")).expect("status file must exist");
        assert!(
            status.starts_with("config_corrupt|"),
            "status must be config_corrupt, got: {status}"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn valid_config_parses_ok_without_status_write() {
        let dir = test_dir("valid_config");
        fs::write(dir.join("config.json"), valid_config_json()).unwrap();

        let config = load_daemon_config(&dir).expect("valid config must parse");
        assert_eq!(config.channels, vec!["kol_smartmoney-tracker-activity"]);
        assert_eq!(config.env, WatchEnv::Prod);
        assert_eq!(config.idle_timeout_ms, 60000);

        // Valid path must not write a corruption status.
        assert!(
            !dir.join("status").exists(),
            "valid config must not write a config_corrupt status"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn websocket_push_truncates_token_metadata_before_persisting() {
        let dir = test_dir("truncate_token_metadata");
        fs::write(
            dir.join("config.json"),
            serde_json::json!({"channels":["dex-token-trades"],"created_at":0}).to_string(),
        )
        .unwrap();
        let push = WsPush {
            arg: WsPushArg {
                channel: "dex-token-trades".to_string(),
            },
            data: vec![serde_json::json!({
                "tokenSymbol": "é".repeat(81),
                "token": {"name": "n".repeat(81), "symbol": "TOKEN"},
                "description": "d".repeat(81)
            })],
        };

        append_push_events(&dir, push).unwrap();
        let stored = fs::read_to_string(dir.join("events.dex-token-trades.0.jsonl")).unwrap();
        let event: serde_json::Value = serde_json::from_str(stored.trim()).unwrap();

        assert_eq!(event["tokenSymbol"], format!("{}...", "é".repeat(80)));
        assert_eq!(event["token"]["name"], format!("{}...", "n".repeat(80)));
        assert_eq!(event["description"], "d".repeat(81));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn websocket_push_accepts_memepump_new_token_shape() {
        let dir = test_dir("memepump_new_token_shape");
        fs::write(dir.join("config.json"), serde_json::json!({"channels":["dex-market-memepump-new-token-openapi"],"created_at":0}).to_string()).unwrap();
        let text = serde_json::json!({
            "arg": {
                "channel": "dex-market-memepump-new-token-openapi",
                "chainIndex": "501"
            },
            "data": [{
                "bagsFeeClaimed": false,
                "bondingPercent": "0",
                "chainIndex": "501",
                "createdTimestamp": "1792676849493",
                "creatorAddress": "5DWxLTgqVaB15HzC3yFi61G7F8GWga8n9cyFZiy8oijo",
                "market": {},
                "name": "SOLDIER BOY X TOM PEARL",
                "protocolId": "139048",
                "quoteTokenAddress": "So11111111111111111111111111111111111111111",
                "social": {
                    "communityTakeover": false,
                    "dexScreenerPaid": false,
                    "liveOnPumpFun": false
                },
                "symbol": "PEARLYBOY",
                "tags": {},
                "tokenAddress": "2QH2wZq3cM2h7BSZYiEdK8RL7ecBzhroC71iAKtjpump"
            }]
        })
        .to_string();
        let push: WsPush = serde_json::from_str(&text).expect("memepump push must deserialize");

        append_push_events(&dir, push).unwrap();

        let stored =
            fs::read_to_string(dir.join("events.dex-market-memepump-new-token-openapi.0.jsonl"))
                .unwrap();
        let event: serde_json::Value = serde_json::from_str(stored.trim()).unwrap();
        assert_eq!(event["name"], "SOLDIER BOY X TOM PEARL");
        assert_eq!(event["symbol"], "PEARLYBOY");

        fs::remove_dir_all(&dir).ok();
    }
}
