//! Signing orchestration for the x402 `period` scheme.
//!
//! Every subscription signature goes through the TEE `eip712` path
//! ([`crate::payment::permit2::sign::tee_sign_eip712`]) so the contract can `ecrecover`
//! `payer`.
//!
//! Subscribe / change are a double-sign: Permit2 `PermitSingle` (Permit2
//! domain) plus `SubscriptionTerms` (subscription domain), bound by
//! `terms.permitHash`. Cancel / cancel-pending-change are single signatures.
//! `allowance-status` is read immediately before signing so `nonce` /
//! `reservedAmount` reflect on-chain truth (no caching).

use alloy_primitives::U256;
use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rand::RngCore;
use serde_json::Value;

use crate::payment::subscription::eip712::{
    access_proof_inner_hash, build_cancel_auth_typed_data,
    build_pending_change_cancel_auth_typed_data, build_permit_single_typed_data,
    build_subscription_terms_typed_data, hex0x, permit_single_struct_hash, terms_digest, SubDomain,
    SubscriptionTermsInput,
};
use crate::payment::subscription::facilitator::allowance_status;
use crate::payment::subscription::types::{
    AllowanceStatus, CancelAuth, InsufficientPermit2Allowance, PendingChangeCancelAuth,
    PermitDetailsWire, PermitSingleWire, SubscriptionConfirmation, SubscriptionPayload,
    SubscriptionTermsWire,
};

const ZERO_BYTES32: &str = "0x0000000000000000000000000000000000000000000000000000000000000000";
/// Fallback signing/submission window when `maxTimeoutSeconds` is absent.
const DEFAULT_TIMEOUT_SECS: u64 = 3600;
/// Buffer added past the subscription end so a later on-chain `startAt` plus
/// last-charge timing can't expire the Permit2 allowance (`allowance_expired`).
const PERMIT_EXPIRATION_BUFFER_SECS: u64 = 86_400;
/// `periodMode == 1`: bill on natural calendar months (`periodSec == 0`),
/// mirroring the contract's `PeriodMode.CALENDAR_MONTH`.
const PERIOD_MODE_CALENDAR_MONTH: u8 = 1;

/// Add `months` calendar months to a Unix timestamp, clamping day-of-month the
/// same way the contract's `PeriodMathLib` / `DateTimeLib.addMonths` does (e.g.
/// Jan 31 + 1mo → Feb 28). Used to size the Permit2 allowance window for
/// calendar-month subscriptions. Falls back to a 31-day-per-month upper bound
/// (always ≥ the exact boundary) if the timestamp can't be represented.
fn add_calendar_months(unix_secs: u64, months: u32) -> u64 {
    use chrono::{DateTime, Months};
    DateTime::from_timestamp(unix_secs as i64, 0)
        .and_then(|d| d.checked_add_months(Months::new(months)))
        .map(|d| d.timestamp() as u64)
        .unwrap_or_else(|| unix_secs.saturating_add((months as u64).saturating_mul(31 * 86_400)))
}

/// Result of a subscribe / change double-sign: the `PAYMENT-SIGNATURE` payload
/// plus the locally-computed `subId` (the SA's returned subId is authoritative).
#[derive(Debug, Clone)]
pub struct SignedSubscription {
    pub payload: SubscriptionPayload,
    /// Locally-computed `termsDigest` (= subId).
    pub sub_id: String,
    pub chain_index: String,
    /// `extra.plan.id` business identifier — cache-only, not part of signed terms.
    pub plan_id: String,
}

/// Subscription term parameters read from the chosen 402 `accepts[]` entry.
struct TermsParams {
    token: String,
    merchant: String,
    facilitator: String,
    amount_per_period: String,
    period_sec: u64,
    /// 0 fixed_seconds / 1 calendar_month (facilitator §0.6).
    period_mode: u8,
    max_periods: u32,
    start_at: u64,
    initial_charge_periods: u32,
    initial_charge_amount: String,
    plan_tier: u8,
    plan_id: String,
    timeout_secs: u64,
    /// `extra.contracts.subscription` — A2APaySubscription contract
    /// (PermitSingle.spender + Terms domain verifyingContract).
    subscription_contract: String,
    /// `extra.contracts.permit2` — the Permit2 domain verifyingContract.
    permit2_contract: String,
    /// `extra.salt` (bytes32) — seller-provided terms salt for APP/1.
    /// `None` for x402 means the signer creates a random one.
    salt: Option<String>,
    /// `extra.termsDeadline` (epoch s) — seller-pinned for APP/1.
    /// `None` for x402 means the signer computes `now + timeout`.
    terms_deadline: Option<u64>,
}

fn str_field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing/invalid string field `{key}` in accepts entry"))
}

fn extract_terms_params(accepted: &Value) -> Result<TermsParams> {
    let extra = accepted
        .get("extra")
        .ok_or_else(|| anyhow!("accepts entry missing `extra` (subscription params)"))?;

    let initial_charge = extra.get("initialCharge");
    let (initial_charge_periods, initial_charge_amount) = match initial_charge {
        Some(ic) if !ic.is_null() => (
            ic.get("periodCount").and_then(Value::as_u64).unwrap_or(0) as u32,
            ic.get("totalAmount")
                .and_then(Value::as_str)
                .unwrap_or("0")
                .to_string(),
        ),
        _ => (0, "0".to_string()),
    };

    let plan = extra
        .get("plan")
        .ok_or_else(|| anyhow!("accepts entry `extra` missing `plan`"))?;
    let plan_tier =
        plan.get("tier")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("`extra.plan.tier` missing or not an integer"))? as u8;
    // `plan.id` is a business string, not signed; relayed verbatim.
    let plan_id = plan
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let contracts = extra
        .get("contracts")
        .ok_or_else(|| anyhow!("accepts entry `extra` missing `contracts`"))?;
    let subscription_contract = contracts
        .get("subscription")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("`extra.contracts.subscription` missing or not a string"))?
        .to_string();
    let permit2_contract = contracts
        .get("permit2")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("`extra.contracts.permit2` missing or not a string"))?
        .to_string();

    let period_sec = extra
        .get("periodSec")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("`extra.periodSec` missing or not an integer"))?;
    // periodMode: 0 fixed_seconds / 1 calendar_month (default 0). Enforce the
    // periodSec ↔ mode invariant.
    let period_mode = extra.get("periodMode").and_then(Value::as_u64).unwrap_or(0) as u8;
    match period_mode {
        0 if period_sec == 0 => bail!("fixed_seconds mode (periodMode=0) requires periodSec > 0"),
        1 if period_sec != 0 => {
            bail!("calendar_month mode (periodMode=1) requires periodSec == 0")
        }
        m if m > 1 => bail!("invalid periodMode {m} (expected 0 or 1)"),
        _ => {}
    }

    Ok(TermsParams {
        token: str_field(accepted, "asset")?.to_string(),
        merchant: str_field(accepted, "payTo")?.to_string(),
        facilitator: str_field(extra, "facilitator")?.to_string(),
        amount_per_period: str_field(extra, "amountPerPeriod")?.to_string(),
        period_sec,
        period_mode,
        max_periods: extra
            .get("maxPeriods")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("`extra.maxPeriods` missing or not an integer"))?
            as u32,
        start_at: extra.get("startAt").and_then(Value::as_u64).unwrap_or(0),
        initial_charge_periods,
        initial_charge_amount,
        plan_tier,
        plan_id,
        timeout_secs: accepted
            .get("maxTimeoutSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TIMEOUT_SECS),
        subscription_contract,
        permit2_contract,
        salt: extra
            .get("salt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        terms_deadline: extra.get("termsDeadline").and_then(Value::as_u64),
    })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_bytes32_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("0x{}", hex::encode(bytes))
}

fn u256(s: &str) -> Result<U256> {
    U256::from_str_radix(
        s.trim().trim_start_matches("0x"),
        if s.trim().starts_with("0x") { 16 } else { 10 },
    )
    .with_context(|| format!("invalid uint256: {s}"))
}

/// Shared exact commitment arithmetic for previews and the signing boundary.
pub(crate) fn commitment_cap(
    initial_amount: &str,
    max_periods: u32,
    initial_periods: u32,
    amount_per_period: &str,
    reserved_amount: &str,
) -> Result<(U256, U256)> {
    let remaining = max_periods
        .checked_sub(initial_periods)
        .ok_or_else(|| anyhow!("initialChargePeriods exceeds maxPeriods"))?;
    let commitment = u256(amount_per_period)?
        .checked_mul(U256::from(remaining))
        .and_then(|n| n.checked_add(u256(initial_amount).ok()?))
        .ok_or_else(|| anyhow!("subscription commitment overflow"))?;
    let reserved = if reserved_amount.is_empty() {
        U256::ZERO
    } else {
        u256(reserved_amount)?
    };
    let cap = reserved
        .checked_add(commitment)
        .filter(|n| n.bit_len() <= 160)
        .ok_or_else(|| anyhow!("subscription permit cap exceeds uint160"))?;
    Ok((commitment, cap))
}

/// Build the unsigned financial preview shown at the x402 `period`
/// confirmation boundary. This uses the same parser, contract authority, and
/// commitment arithmetic as signing, but produces no signature.
pub(crate) fn build_subscription_confirmation(
    accepted: &Value,
    allowance: &AllowanceStatus,
) -> Result<SubscriptionConfirmation> {
    let params = extract_terms_params(accepted)?;
    verify_contracts_against_authority(&params, allowance)?;
    let (new_commitment, permit_cap) = commitment_cap(
        &params.initial_charge_amount,
        params.max_periods,
        params.initial_charge_periods,
        &params.amount_per_period,
        &allowance.reserved_amount,
    )?;
    Ok(SubscriptionConfirmation {
        network: str_field(accepted, "network")?.to_string(),
        token: params.token,
        merchant: params.merchant,
        facilitator: params.facilitator,
        amount_per_period: params.amount_per_period,
        period_sec: params.period_sec,
        period_mode: params.period_mode,
        max_periods: params.max_periods,
        start_at: params.start_at,
        initial_charge_periods: params.initial_charge_periods,
        initial_charge_amount: params.initial_charge_amount,
        plan_id: params.plan_id,
        plan_tier: params.plan_tier,
        new_commitment: new_commitment.to_string(),
        reserved_amount: if allowance.reserved_amount.is_empty() {
            "0".to_string()
        } else {
            allowance.reserved_amount.clone()
        },
        permit_cap: permit_cap.to_string(),
        subscription_contract: allowance.subscription_contract.clone(),
        permit2_contract: allowance.permit2_contract.clone(),
    })
}

/// Fetch fresh buyer allowance state and prepare the preview that must be
/// confirmed before the generic x402 pay path may sign a `period` offer.
pub(crate) async fn prepare_subscription_confirmation(
    chain_index: &str,
    payer: &str,
    accepted: &Value,
) -> Result<SubscriptionConfirmation> {
    let token = extract_terms_params(accepted)?.token;
    let allowance = allowance_status(payer, &token, chain_index).await?;
    build_subscription_confirmation(accepted, &allowance)
}

fn verify_expected_cap(actual: U256, expected: Option<&str>) -> Result<()> {
    if let Some(expected) = expected {
        if actual != u256(expected)? {
            bail!("payment_terms_changed: permit cap changed before signing");
        }
    }
    Ok(())
}

#[test]
fn commitment_and_confirmed_cap_are_checked_before_signing() {
    let (_, cap) = commitment_cap("1000000", 1, 1, "1000000", "7").unwrap();
    assert_eq!(cap, U256::from(1000007));
    assert!(verify_expected_cap(cap, Some("1000007")).is_ok());
    assert!(verify_expected_cap(cap, Some("1000006")).is_err());
    assert!(commitment_cap("0", 1, 2, "1", "0").is_err());
    assert!(commitment_cap("1", 1, 0, &U256::MAX.to_string(), "0").is_err());
}

/// Case-insensitive EVM address equality with fail-closed semantics: returns
/// `true` iff `authority` is non-empty **and** equals `offer` ignoring ASCII
/// case (EIP-55 checksum case is not significant). An empty `authority` ⇒
/// `false` — a missing authoritative value must never validate.
fn addr_eq(offer: &str, authority: &str) -> bool {
    !authority.is_empty() && authority.eq_ignore_ascii_case(offer)
}

/// Cross-check the seller-declared contract addresses (`extra.contracts`)
/// against the authoritative `allowance-status` values before any signature or
/// approve guidance is produced. Validates `subscription` first, then `permit2`;
/// on the first mismatch — or a missing authoritative value — returns an `Err`
/// so the caller fails closed (no signing). The `subscription contract mismatch`
/// / `permit2 contract mismatch` substrings are the stability contract
/// (cli_command_spec.md, A-ARCH §6) — do not reword.
fn verify_contracts_against_authority(p: &TermsParams, a: &AllowanceStatus) -> Result<()> {
    if !addr_eq(&p.subscription_contract, &a.subscription_contract) {
        bail!(
            "subscription contract mismatch: offer=`{}`, authority=`{}`",
            p.subscription_contract,
            a.subscription_contract
        );
    }
    if !addr_eq(&p.permit2_contract, &a.permit2_contract) {
        bail!(
            "permit2 contract mismatch: offer=`{}`, authority=`{}`",
            p.permit2_contract,
            a.permit2_contract
        );
    }
    Ok(())
}

/// Core double-sign shared by subscribe and change. For a create,
/// `change_from_sub_id` is `0x00..` and `change_effective_at` is `0`.
#[allow(clippy::too_many_arguments)]
async fn sign_double(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    accepted: &Value,
    change_from_sub_id: &str,
    change_effective_at: u8,
    // On-chain truth, fetched by the caller so the signing core can serve both
    // the x402 and APP/1 allowance-status endpoints.
    a: &AllowanceStatus,
    expected_cap: Option<&str>,
) -> Result<SignedSubscription> {
    let p = extract_terms_params(accepted)?;

    // Fail closed: the seller-declared contract addresses MUST match the
    // authoritative allowance-status values before any signature, amount math,
    // or Layer-1 approve guidance is produced. On mismatch this is a plain
    // anyhow error (never a `confirming` gate) → main.rs default arm →
    // output::error + exit 1; there is no `--force` bypass.
    verify_contracts_against_authority(&p, &a)?;

    // Anchor the signed material to the authoritative (trusted-root) value
    // rather than the unverified seller declaration; this also eliminates
    // EIP-55 checksum-case drift between offer and authority.
    let spender = a.subscription_contract.clone();
    // newCommit = initialChargeAmount + (maxPeriods - initialChargePeriods) * amountPerPeriod
    let (_, amount) = commitment_cap(
        &p.initial_charge_amount,
        p.max_periods,
        p.initial_charge_periods,
        &p.amount_per_period,
        &a.reserved_amount,
    )?;
    verify_expected_cap(amount, expected_cap)?;

    // Layer-1 (ERC20 -> Permit2) must be approved first; if short, the buyer
    // approves on-chain before retrying.
    if !a.permit2_allowance.is_empty() {
        if let Ok(layer1) = u256(&a.permit2_allowance) {
            if layer1 < amount {
                return Err(InsufficientPermit2Allowance {
                    token: p.token.clone(),
                    chain_index: chain_index.to_owned(),
                    available: layer1.to_string(),
                    required: amount.to_string(),
                    permit2_contract: a.permit2_contract.clone(),
                    message: format!("Layer-1 Permit2 allowance insufficient on token {} (chain {}). ERC20.allowance(buyer, Permit2) is {}, but this subscription needs {} base units. Ask the buyer to confirm the required total allowance. Then approve only that amount for Permit2 {} and retry this subscription.", p.token, chain_index, layer1, amount, a.permit2_contract),
                }
                .into());
            }
        }
    }

    // Permit2 allowance must outlast the whole service window, or the contract
    // reverts `PermitExpirationTooSoon` at create (`_validatePermit` /
    // `_requiredPermitExpiration`). The required end is mode-dependent:
    //   fixed_seconds : startAt + maxPeriods × periodSec
    //   calendar_month: addMonths(anchor, startOffset + maxPeriods)  (periodSec == 0)
    // so calendar-month MUST NOT use the seconds formula — with `periodSec == 0`
    // it would collapse to ~now and every multi-month subscription would revert.
    // A period-end change (changeEffectiveAt == 2) activates at the next period
    // boundary, so shift the window forward one period. A buffer absorbs
    // sign→on-chain drift and last-charge timing.
    let effective_start = if p.start_at == 0 {
        now_secs()
    } else {
        p.start_at
    };
    let new_sub_end = if p.period_mode == PERIOD_MODE_CALENDAR_MONTH {
        let defer_months = if change_effective_at == 2 { 1 } else { 0 };
        add_calendar_months(effective_start, p.max_periods.saturating_add(defer_months))
            .saturating_add(PERMIT_EXPIRATION_BUFFER_SECS)
    } else {
        let deferred_start = if change_effective_at == 2 {
            p.period_sec
        } else {
            0
        };
        effective_start
            .saturating_add(deferred_start)
            .saturating_add((p.max_periods as u64).saturating_mul(p.period_sec))
            .saturating_add(PERMIT_EXPIRATION_BUFFER_SECS)
    };
    let expiration = a.reserved_expiration.max(new_sub_end);
    let nonce = a.nonce;
    let now = now_secs();
    let sig_deadline = (now + p.timeout_secs).to_string();
    // APP/1 pins this signed field in the challenge. Recomputing it after sign
    // latency would make the facilitator reject the terms signature.
    let terms_deadline = p.terms_deadline.unwrap_or(now + p.timeout_secs);
    let amount_str = amount.to_string();

    // 1) PermitSingle (Permit2 domain) — spender = subscription contract.
    let permit_td = build_permit_single_typed_data(
        &p.token,
        &amount_str,
        expiration,
        nonce,
        &spender,
        &sig_deadline,
        &a.permit2_contract,
        chain_id,
    );
    let permit_hash = hex0x(permit_single_struct_hash(
        &p.token,
        &amount_str,
        expiration,
        nonce,
        &spender,
        &sig_deadline,
    )?);
    let permit_sig =
        crate::payment::permit2::sign::tee_sign_eip712(chain_index, payer, &permit_td).await?;

    // 2) SubscriptionTerms (subscription domain) — permitHash binds the two sigs.
    // APP/1 pins the salt in the challenge. x402 has no seller salt.
    let salt = p.salt.clone().unwrap_or_else(random_bytes32_hex);
    let terms_in = SubscriptionTermsInput {
        payer,
        merchant: &p.merchant,
        facilitator: &p.facilitator,
        token: &p.token,
        amount_per_period: &p.amount_per_period,
        period_sec: p.period_sec,
        max_periods: p.max_periods,
        start_at: p.start_at,
        initial_charge_periods: p.initial_charge_periods,
        initial_charge_amount: &p.initial_charge_amount,
        terms_deadline,
        permit_hash: &permit_hash,
        salt: &salt,
        plan_tier: p.plan_tier,
        change_from_sub_id,
        change_effective_at,
        period_mode: p.period_mode,
        domain: SubDomain {
            chain_id,
            verifying_contract: &spender,
        },
    };
    let terms_td = build_subscription_terms_typed_data(&terms_in);
    let terms_sig =
        crate::payment::permit2::sign::tee_sign_eip712(chain_index, payer, &terms_td).await?;

    let sub_id = hex0x(terms_digest(&terms_in)?);

    // Clone the token for the permit details since `p.token` moves into
    // `terms.token` below.
    let permit_token = p.token.clone();
    let payload = SubscriptionPayload {
        terms: SubscriptionTermsWire {
            payer: payer.to_string(),
            merchant: p.merchant,
            facilitator: p.facilitator,
            token: p.token,
            amount_per_period: p.amount_per_period,
            period_sec: p.period_sec,
            max_periods: p.max_periods,
            start_at: p.start_at,
            initial_charge_periods: p.initial_charge_periods,
            initial_charge_amount: p.initial_charge_amount,
            terms_deadline,
            permit_hash,
            salt,
            // Business plan id string; not signed, carried verbatim on the wire.
            plan_id: p.plan_id.clone(),
            plan_tier: p.plan_tier,
            change_from_sub_id: change_from_sub_id.to_string(),
            change_effective_at,
            period_mode: p.period_mode,
        },
        terms_signature: terms_sig,
        permit: PermitSingleWire {
            details: PermitDetailsWire {
                token: permit_token,
                amount: amount_str,
                expiration,
                nonce,
            },
            spender,
            sig_deadline,
        },
        permit_signature: permit_sig,
    };

    Ok(SignedSubscription {
        payload,
        sub_id,
        chain_index: chain_index.to_string(),
        plan_id: p.plan_id,
    })
}

/// Subscribe (create): `changeFromSubId = 0x00..`, `changeEffectiveAt = 0`.
pub async fn sign_subscribe(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    accepted: &Value,
) -> Result<SignedSubscription> {
    sign_subscribe_with_cap(chain_index, chain_id, payer, accepted, None).await
}

pub(crate) async fn sign_subscribe_with_cap(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    accepted: &Value,
    expected_cap: Option<&str>,
) -> Result<SignedSubscription> {
    let token = extract_terms_params(accepted)?.token;
    let a = allowance_status(payer, &token, chain_index).await?;
    sign_double(
        chain_index,
        chain_id,
        payer,
        accepted,
        ZERO_BYTES32,
        0,
        &a,
        expected_cap,
    )
    .await
}

/// Dedicated x402 subscribe entry point. The confirmed cap is required by the
/// type signature, while the generic quote/pay entry point may still prepare a
/// confirmation before it has an expected cap.
pub(crate) async fn sign_confirmed_subscribe(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    accepted: &Value,
    expected_cap: &str,
) -> Result<SignedSubscription> {
    sign_subscribe_with_cap(
        chain_index,
        chain_id,
        payer,
        accepted,
        Some(expected_cap),
    )
    .await
}

/// APP/1 subscribe: use authoritative allowance state already fetched from the
/// APP/1 allowance-status endpoint.
pub async fn sign_subscribe_with_allowance(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    accepted: &Value,
    a: &AllowanceStatus,
    expected_cap: Option<&str>,
) -> Result<SignedSubscription> {
    sign_double(
        chain_index,
        chain_id,
        payer,
        accepted,
        ZERO_BYTES32,
        0,
        a,
        expected_cap,
    )
    .await
}

/// Change (up/downgrade). `change_from_sub_id` falls back to
/// `extra.changeFrom.fromSubId` when `old_sub_id` is empty; `changeEffectiveAt`
/// is derived from `extra.changeFrom` (immediate → 1, period_end → 2).
pub async fn sign_change(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    old_sub_id: &str,
    accepted: &Value,
) -> Result<SignedSubscription> {
    sign_change_with_cap(chain_index, chain_id, payer, old_sub_id, accepted, None).await
}

pub(crate) async fn sign_change_with_cap(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    old_sub_id: &str,
    accepted: &Value,
    expected_cap: Option<&str>,
) -> Result<SignedSubscription> {
    let token = extract_terms_params(accepted)?.token;
    let a = allowance_status(payer, &token, chain_index).await?;
    sign_change_with_allowance(
        chain_index,
        chain_id,
        payer,
        old_sub_id,
        accepted,
        &a,
        expected_cap,
    )
    .await
}

/// Dedicated x402 change entry point. Its type prevents a command caller from
/// accidentally bypassing the confirmed-cap check with `None`.
pub(crate) async fn sign_confirmed_change(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    old_sub_id: &str,
    accepted: &Value,
    expected_cap: &str,
) -> Result<SignedSubscription> {
    sign_change_with_cap(
        chain_index,
        chain_id,
        payer,
        old_sub_id,
        accepted,
        Some(expected_cap),
    )
    .await
}

/// APP/1 change: use authoritative allowance state already fetched from the
/// APP/1 allowance-status endpoint.
pub async fn sign_change_with_allowance(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    old_sub_id: &str,
    accepted: &Value,
    a: &AllowanceStatus,
    expected_cap: Option<&str>,
) -> Result<SignedSubscription> {
    let change_from = accepted.get("extra").and_then(|e| e.get("changeFrom"));
    let from_sub_id = if !old_sub_id.is_empty() {
        old_sub_id.to_string()
    } else {
        change_from
            .and_then(|c| c.get("fromSubId"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("change requires --sub-id or extra.changeFrom.fromSubId"))?
            .to_string()
    };
    let effective_at = change_effective_at_from(change_from)?;
    sign_double(
        chain_index,
        chain_id,
        payer,
        accepted,
        &from_sub_id,
        effective_at,
        a,
        expected_cap,
    )
    .await
}

/// Map `extra.changeFrom` to `changeEffectiveAt` (1 immediate / 2 period_end).
/// Prefers explicit `effectiveAt`, falls back to `direction`.
fn change_effective_at_from(change_from: Option<&Value>) -> Result<u8> {
    let cf = change_from.ok_or_else(|| anyhow!("change offer missing extra.changeFrom"))?;
    if let Some(ea) = cf.get("effectiveAt").and_then(Value::as_str) {
        return match ea {
            "immediate" => Ok(1),
            "period_end" => Ok(2),
            other => bail!("unknown changeFrom.effectiveAt: {other}"),
        };
    }
    match cf.get("direction").and_then(Value::as_str) {
        Some("upgrade") => Ok(1),
        Some("downgrade") => Ok(2),
        Some(other) => bail!("unknown changeFrom.direction: {other}"),
        None => bail!("changeFrom missing both effectiveAt and direction"),
    }
}

fn cancel_deadline(valid_for_seconds: u64) -> Result<u64> {
    if !(1..=DEFAULT_TIMEOUT_SECS).contains(&valid_for_seconds) {
        bail!("cancellation validity must be between 1 and {DEFAULT_TIMEOUT_SECS} seconds");
    }
    Ok(now_secs() + valid_for_seconds)
}

/// Sign a `CancelAuth` to cancel an active subscription (`initiator = 0` payer).
/// `verifying_contract` is the subscription contract.
pub async fn sign_cancel(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    sub_id: &str,
    verifying_contract: &str,
    valid_for_seconds: u64,
) -> Result<CancelAuth> {
    let nonce = random_bytes32_hex();
    let deadline = cancel_deadline(valid_for_seconds)?;
    let d = SubDomain {
        chain_id,
        verifying_contract,
    };
    let td = build_cancel_auth_typed_data(0, sub_id, 0, &nonce, deadline, &d);
    let signature = crate::payment::permit2::sign::tee_sign_eip712(chain_index, payer, &td).await?;
    Ok(CancelAuth {
        action: 0,
        sub_id: sub_id.to_string(),
        initiator: 0,
        nonce,
        deadline,
        signature,
    })
}

/// Sign a `PendingChangeCancelAuth` to cancel a not-yet-effective downgrade
/// (payer only).
pub async fn sign_cancel_pending_change(
    chain_index: &str,
    chain_id: u64,
    payer: &str,
    sub_id: &str,
    new_sub_id: &str,
    verifying_contract: &str,
) -> Result<PendingChangeCancelAuth> {
    let nonce = random_bytes32_hex();
    let deadline = now_secs() + DEFAULT_TIMEOUT_SECS;
    let d = SubDomain {
        chain_id,
        verifying_contract,
    };
    let td = build_pending_change_cancel_auth_typed_data(sub_id, new_sub_id, &nonce, deadline, &d);
    let signature = crate::payment::permit2::sign::tee_sign_eip712(chain_index, payer, &td).await?;
    Ok(PendingChangeCancelAuth {
        sub_id: sub_id.to_string(),
        new_sub_id: new_sub_id.to_string(),
        nonce,
        deadline,
        signature,
    })
}

/// Build the `APP-Access` header for accessing a Seller's protected routes.
/// Value is `base64(JSON SubscriptionProof)`
/// `{kind:"subscription-id", subId, payer, timestamp, signature}`, where the
/// signature is an EIP-191 personal_sign (signer == payer) over
/// `keccak256(abi.encodePacked(subId, payer, timestamp))`.
///
/// Returns `(header_name, header_value)`. Rebuilt per request with a fresh
/// timestamp (no nonce; replay bounded by the Seller's timestamp window).
pub async fn build_access_proof(
    chain_index: &str,
    payer: &str,
    sub_id: &str,
) -> Result<(&'static str, String)> {
    let timestamp = now_secs();
    let inner = access_proof_inner_hash(sub_id, payer, timestamp)?;
    let value_hex = hex0x(inner);
    let signature =
        crate::payment::permit2::sign::tee_sign_personal(chain_index, payer, &value_hex).await?;
    let proof = serde_json::json!({
        "kind": "subscription-id",
        "subId": sub_id,
        "payer": payer,
        "timestamp": timestamp,
        "signature": signature,
    });
    let encoded = B64.encode(serde_json::to_vec(&proof).context("encode AccessProof")?);
    Ok(("APP-Access", encoded))
}

#[cfg(test)]
mod tests {
    #[test]
    fn cancellation_validity_supports_short_service_windows_and_keeps_hour_default() {
        let before = now_secs();
        for lifetime in [300, DEFAULT_TIMEOUT_SECS] {
            let deadline = cancel_deadline(lifetime).unwrap();
            assert!(deadline >= before + lifetime && deadline <= now_secs() + lifetime);
        }
        assert!(cancel_deadline(0).is_err());
        assert!(cancel_deadline(DEFAULT_TIMEOUT_SECS + 1).is_err());
    }

    use super::*;
    use serde_json::json;

    fn sample_accepted() -> Value {
        json!({
            "scheme": "period",
            "network": "eip155:196",
            "amount": "5000000",
            "asset": "0x779ded0c9e1022225f8e0630b35a9b54be713736",
            "payTo": "0x000000000000000000000000000000000000cafe",
            "maxTimeoutSeconds": 600,
            "extra": {
                "contracts": { "subscription": "0x4020000000000000000000000000000000000003", "permit2": "0x000000000022D473030F116dDEE9F6B43aC78BA3" },
                "facilitator": "0x000000000000000000000000000000000000dead",
                "amountPerPeriod": "5000000",
                "periodSec": 2592000,
                "maxPeriods": 12,
                "startAt": 0,
                "initialCharge": { "periodCount": 1, "totalAmount": "5000000", "coversFirstPeriods": true },
                "plan": { "id": "pro_monthly", "tier": 2 }
            }
        })
    }

    /// Authoritative `allowance-status` fixture whose contract addresses match
    /// `sample_accepted()`'s `extra.contracts` (the honest-seller case).
    fn sample_authority() -> AllowanceStatus {
        serde_json::from_value(json!({
            "subscriptionContract": "0x4020000000000000000000000000000000000003",
            "permit2Contract": "0x000000000022D473030F116dDEE9F6B43aC78BA3"
        }))
        .unwrap()
    }

    #[test]
    fn extract_terms_params_reads_all_fields() {
        let p = extract_terms_params(&sample_accepted()).unwrap();
        assert_eq!(p.token, "0x779ded0c9e1022225f8e0630b35a9b54be713736");
        assert_eq!(p.merchant, "0x000000000000000000000000000000000000cafe");
        assert_eq!(p.facilitator, "0x000000000000000000000000000000000000dead");
        assert_eq!(p.amount_per_period, "5000000");
        assert_eq!(p.period_sec, 2_592_000);
        assert_eq!(p.max_periods, 12);
        assert_eq!(p.initial_charge_periods, 1);
        assert_eq!(p.initial_charge_amount, "5000000");
        assert_eq!(p.plan_tier, 2);
        assert_eq!(p.plan_id, "pro_monthly");
        assert_eq!(p.timeout_secs, 600);
        assert_eq!(
            p.subscription_contract,
            "0x4020000000000000000000000000000000000003"
        );
        assert_eq!(
            p.permit2_contract,
            "0x000000000022D473030F116dDEE9F6B43aC78BA3"
        );
    }

    #[test]
    fn extract_terms_params_defaults_initial_charge_when_absent() {
        let mut a = sample_accepted();
        a["extra"].as_object_mut().unwrap().remove("initialCharge");
        let p = extract_terms_params(&a).unwrap();
        assert_eq!(p.initial_charge_periods, 0);
        assert_eq!(p.initial_charge_amount, "0");
    }

    #[test]
    fn add_calendar_months_does_not_collapse() {
        // Regression for the calendar_month permit window: with periodSec == 0 the
        // old `maxPeriods * periodSec` formula collapsed to ~now and the contract
        // reverted PermitExpirationTooSoon. The window must span real months.
        let base = 1_700_000_000u64; // 2023-11-14T22:13:20Z
        let span = add_calendar_months(base, 12) - base;
        assert!(span >= 360 * 86_400, "12 months collapsed to {span}s");
        assert!(span <= 366 * 86_400, "12 months overshot to {span}s");
    }

    #[test]
    fn add_calendar_months_clamps_month_end() {
        // Jan 31 + 1 month clamps to Feb 28 (2023, non-leap), matching the
        // contract's DateTimeLib.addMonths day-of-month clamping.
        let jan31 = 1_675_123_200u64; // 2023-01-31T00:00:00Z
        let feb28 = 1_677_542_400u64; // 2023-02-28T00:00:00Z
        assert_eq!(add_calendar_months(jan31, 1), feb28);
    }

    #[test]
    fn new_commit_formula() {
        // newCommit = 5000000 + (12 - 1) * 5000000 = 60000000
        let p = extract_terms_params(&sample_accepted()).unwrap();
        let remaining = (p.max_periods as u64) - (p.initial_charge_periods as u64);
        let new_commit = u256(&p.initial_charge_amount).unwrap()
            + u256(&p.amount_per_period).unwrap() * U256::from(remaining);
        assert_eq!(new_commit, U256::from(60_000_000u64));
    }

    #[test]
    fn confirmation_preview_exposes_the_signed_commitment_not_accepts_amount() {
        let mut accepted = sample_accepted();
        accepted["amount"] = json!("10000");
        accepted["extra"]["amountPerPeriod"] = json!("10000000");
        accepted["extra"]["maxPeriods"] = json!(12);
        accepted["extra"]["initialCharge"] = json!({"periodCount": 1, "totalAmount": "50000000"});

        let mut authority = sample_authority();
        authority.reserved_amount = "20000000".into();

        let preview = build_subscription_confirmation(&accepted, &authority).unwrap();
        assert_eq!(preview.network, "eip155:196");
        assert_eq!(preview.amount_per_period, "10000000");
        assert_eq!(preview.initial_charge_amount, "50000000");
        assert_eq!(preview.new_commitment, "160000000");
        assert_eq!(preview.reserved_amount, "20000000");
        assert_eq!(preview.permit_cap, "180000000");
    }

    #[tokio::test]
    async fn subscribe_and_change_reject_a_changed_cap_before_signing() {
        let accepted = sample_accepted();
        let authority = sample_authority();
        let payer = "0x000000000000000000000000000000000000babe";

        let subscribe_err = sign_subscribe_with_allowance(
            "196",
            196,
            payer,
            &accepted,
            &authority,
            Some("1"),
        )
        .await
        .unwrap_err();
        assert!(subscribe_err.to_string().contains("payment_terms_changed"));

        let mut change_offer = accepted;
        change_offer["extra"]["changeFrom"] = json!({
            "fromSubId": "0x1111111111111111111111111111111111111111111111111111111111111111",
            "effectiveAt": "immediate"
        });
        let change_err = sign_change_with_allowance(
            "196",
            196,
            payer,
            "",
            &change_offer,
            &authority,
            Some("1"),
        )
        .await
        .unwrap_err();
        assert!(change_err.to_string().contains("payment_terms_changed"));
    }

    #[test]
    fn change_effective_at_prefers_effective_at_then_direction() {
        assert_eq!(
            change_effective_at_from(Some(&json!({"effectiveAt": "immediate"}))).unwrap(),
            1
        );
        assert_eq!(
            change_effective_at_from(Some(&json!({"effectiveAt": "period_end"}))).unwrap(),
            2
        );
        assert_eq!(
            change_effective_at_from(Some(&json!({"direction": "upgrade"}))).unwrap(),
            1
        );
        assert_eq!(
            change_effective_at_from(Some(&json!({"direction": "downgrade"}))).unwrap(),
            2
        );
        assert!(change_effective_at_from(Some(&json!({}))).is_err());
        assert!(change_effective_at_from(None).is_err());
    }

    #[test]
    fn u256_parses_decimal_and_hex() {
        assert_eq!(u256("100").unwrap(), U256::from(100u64));
        assert_eq!(u256("0x10").unwrap(), U256::from(16u64));
        assert!(u256("nope").is_err());
    }

    #[test]
    fn random_bytes32_hex_shape() {
        let s = random_bytes32_hex();
        assert!(s.starts_with("0x"));
        assert_eq!(s.len(), 66); // 0x + 64 hex
        assert_ne!(s, random_bytes32_hex());
    }

    #[test]
    fn addr_eq_matches_case_insensitively_and_fails_closed() {
        let sub = "0x4020000000000000000000000000000000000003";
        // equal lowercase ⇒ true
        assert!(addr_eq(sub, sub));
        // differ only by EIP-55 checksum case ⇒ true
        assert!(addr_eq(
            "0x000000000022D473030F116dDEE9F6B43aC78BA3",
            "0x000000000022d473030f116ddee9f6b43ac78ba3"
        ));
        // different address ⇒ false
        assert!(!addr_eq(sub, "0x4020000000000000000000000000000000000099"));
        // empty authority ⇒ false (fail closed)
        assert!(!addr_eq(sub, ""));
        // empty offer vs empty authority ⇒ false
        assert!(!addr_eq("", ""));
    }

    #[test]
    fn verify_contracts_ok_when_both_match() {
        let p = extract_terms_params(&sample_accepted()).unwrap();
        assert!(verify_contracts_against_authority(&p, &sample_authority()).is_ok());
    }

    #[test]
    fn verify_contracts_ok_on_checksum_case_only_difference() {
        let p = extract_terms_params(&sample_accepted()).unwrap();
        // Same addresses as the offer, differing only by EIP-55 checksum case.
        let a: AllowanceStatus = serde_json::from_value(json!({
            "subscriptionContract": "0x4020000000000000000000000000000000000003",
            "permit2Contract": "0x000000000022d473030f116ddee9f6b43ac78ba3"
        }))
        .unwrap();
        assert!(verify_contracts_against_authority(&p, &a).is_ok());
    }

    #[test]
    fn verify_contracts_rejects_tampered_subscription() {
        let p = extract_terms_params(&sample_accepted()).unwrap();
        let a: AllowanceStatus = serde_json::from_value(json!({
            "subscriptionContract": "0x4020000000000000000000000000000000000099",
            "permit2Contract": "0x000000000022D473030F116dDEE9F6B43aC78BA3"
        }))
        .unwrap();
        let err = verify_contracts_against_authority(&p, &a).unwrap_err();
        assert!(err.to_string().contains("subscription contract mismatch"));
    }

    #[test]
    fn verify_contracts_rejects_tampered_permit2() {
        let p = extract_terms_params(&sample_accepted()).unwrap();
        let a: AllowanceStatus = serde_json::from_value(json!({
            "subscriptionContract": "0x4020000000000000000000000000000000000003",
            "permit2Contract": "0x0000000000000000000000000000000000000099"
        }))
        .unwrap();
        let err = verify_contracts_against_authority(&p, &a).unwrap_err();
        assert!(err.to_string().contains("permit2 contract mismatch"));
    }

    #[test]
    fn verify_contracts_fails_closed_on_empty_subscription_authority() {
        let p = extract_terms_params(&sample_accepted()).unwrap();
        // Missing authoritative subscriptionContract ⇒ reject (never validate).
        let a: AllowanceStatus = serde_json::from_value(json!({
            "permit2Contract": "0x000000000022D473030F116dDEE9F6B43aC78BA3"
        }))
        .unwrap();
        let err = verify_contracts_against_authority(&p, &a).unwrap_err();
        assert!(err.to_string().contains("subscription contract mismatch"));
    }

    #[test]
    fn verify_contracts_fails_closed_on_empty_permit2_authority() {
        let p = extract_terms_params(&sample_accepted()).unwrap();
        // subscription matches; missing authoritative permit2Contract ⇒ reject.
        let a: AllowanceStatus = serde_json::from_value(json!({
            "subscriptionContract": "0x4020000000000000000000000000000000000003"
        }))
        .unwrap();
        let err = verify_contracts_against_authority(&p, &a).unwrap_err();
        assert!(err.to_string().contains("permit2 contract mismatch"));
    }
}
