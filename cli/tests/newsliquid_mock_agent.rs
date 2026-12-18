//! Deterministic mock Agent scenarios for the billing Skill. No live Agent,
//! wallet, signer, HTTP client or transaction submission is used here.
use serde_json::{json, Value};
use std::collections::VecDeque;

const BILLING: &str =
    include_str!("../../skills/okx-mcp-services/references/newsliquid/billing.md");
const WALLET: &str = "0x1111111111111111111111111111111111111111";
const RECIPIENT: &str = "0x3333333333333333333333333333333333333333";
const NEW_RECIPIENT: &str = "0x4444444444444444444444444444444444444444";

fn snapshot(kind: &str, recipient: &str) -> Value {
    // Mock unsigned prepare output, with amounts already formatted for display.
    json!({"kind":kind,"wallet":WALLET,"accepted":{"payTo":recipient},
        "product":"NewsLiquid","network":"X Layer","payment":"2 USDT",
        "expiry":"2026-12-16 12:00 UTC","firstCharge":"2027-01-15 12:00 UTC",
        "cap":"30 USDT","planCost":"24 USDT","reserved":"6 USDT"})
}

fn render_card(terms: &Value) -> String {
    let renewal = terms["kind"] == "auto_renew";
    let section = if renewal {
        "Independent automatic-renewal authorization:"
    } else {
        "Single month or one-time quota package:"
    };
    let mut card = BILLING
        .split_once(section)
        .unwrap()
        .1
        .split_once("```text\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0
        .to_string();
    card = card.replace(
        "{For a single-month plan: This purchase buys one month only.}",
        if terms["kind"] == "subscription" {
            "This purchase buys one month only."
        } else {
            ""
        },
    );
    card = card.replace(
        "{If an increase is needed: Enabling 12-period renewal requires raising the payment authorization cap from {old amount} to {actual maximum amount}. Otherwise: The current authorization cap is sufficient; no increase is needed.}",
        "The current authorization cap is sufficient; no increase is needed.",
    );
    for (placeholder, value) in [
        ("{product name}", &terms["product"]),
        ("{name}", &terms["product"]),
        ("{address}", &terms["wallet"]),
        (
            "{full validated recipient address}",
            &terms["accepted"]["payTo"],
        ),
        ("{network}", &terms["network"]),
        ("{this order's amount and currency}", &terms["payment"]),
        ("{amount and currency}", &terms["payment"]),
        ("{time and timezone}", &terms["expiry"]),
        (
            "{current plan's actual expiry time and timezone}",
            &terms["firstCharge"],
        ),
        (
            "{actual maximum authorized amount and currency}",
            &terms["cap"],
        ),
        ("{actual maximum amount and currency}", &terms["cap"]),
    ] {
        card = card.replace(placeholder, value.as_str().unwrap());
    }
    if renewal {
        card.push_str(&format!(
            "The authorization cap includes {} for this plan and {} in existing commitments.\n",
            terms["planCost"].as_str().unwrap(),
            terms["reserved"].as_str().unwrap()
        ));
    }
    assert!(!card.contains('{'), "unfilled mock card: {card}");
    card
}

#[derive(Clone, Copy)]
enum Evidence {
    // Explicitly established by authoritative mock diagnostics, not inferred
    // from a broad error code. These are harness types, not CLI output fields.
    RecipientMissing,
    RecipientInvalid,
    RecipientMismatch,
    OtherOrUnknown,
}

enum Validation {
    Valid(Value),
    Failed {
        code: &'static str,
        evidence: Evidence,
    },
}

#[derive(Debug, PartialEq)]
enum Event {
    Validate(&'static str),
    Card(String),
    Failure(String),
    Consent(usize),
    MockSign(String),
}

struct MockAgent {
    // Scripted mock tools; every call consumes the expected stage and result.
    responses: VecDeque<(&'static str, Validation)>,
    trace: Vec<Event>,
    pending: Option<(usize, Value)>,
    consent: Option<usize>,
    card_sequence: usize,
}

impl MockAgent {
    fn new(responses: Vec<(&'static str, Validation)>) -> Self {
        Self {
            responses: responses.into(),
            trace: vec![],
            pending: None,
            consent: None,
            card_sequence: 0,
        }
    }

    fn validate(&mut self, stage: &'static str) -> Validation {
        self.trace.push(Event::Validate(stage));
        let (expected, response) = self
            .responses
            .pop_front()
            .expect("mock validation response");
        assert_eq!(stage, expected);
        response
    }

    fn prepare(&mut self) {
        self.pending = None;
        self.consent = None;
        match self.validate("prepare") {
            Validation::Valid(terms) => {
                self.card_sequence += 1;
                self.trace.push(Event::Card(render_card(&terms)));
                self.pending = Some((self.card_sequence, terms));
            }
            Validation::Failed { evidence, .. } => self.fail(evidence),
        }
    }

    fn fail(&mut self, evidence: Evidence) {
        self.pending = None;
        self.consent = None;
        // Read product copy from the actual Skill, so wording regressions fail
        // the scenarios as well as the static documentation contracts.
        let marker = match evidence {
            Evidence::RecipientMissing
            | Evidence::RecipientInvalid
            | Evidence::RecipientMismatch => {
                "clearly identifies a missing, invalid or mismatched `payTo`: "
            }
            Evidence::OtherOrUnknown => "including an unknown cause, say: ",
        };
        let message = BILLING
            .split_once(marker)
            .unwrap()
            .1
            .split('"')
            .nth(1)
            .unwrap();
        self.trace.push(Event::Failure(message.to_string()));
    }

    fn confirm(&mut self, card: usize) {
        if self.pending.as_ref().map(|(current, _)| *current) == Some(card) {
            self.consent = Some(card);
            self.trace.push(Event::Consent(card));
        }
    }

    fn attempt_sign(&mut self) {
        let Some((card, approved)) = self.pending.clone() else {
            return;
        };
        if self.consent != Some(card) {
            return;
        }
        match self.validate("before-sign") {
            Validation::Valid(fresh) => {
                assert_eq!(
                    fresh, approved,
                    "mock valid result must match consented snapshot"
                );
                self.trace.push(Event::MockSign(
                    fresh["accepted"]["payTo"].as_str().unwrap().to_string(),
                ));
                self.pending = None;
                self.consent = None;
            }
            Validation::Failed {
                code: "payment_terms_changed",
                evidence,
            } => {
                // Discard old approval, then obtain and display the full latest
                // prepare snapshot. Rendering never implies fresh consent.
                self.fail(evidence);
                self.prepare();
            }
            Validation::Failed { evidence, .. } => self.fail(evidence),
        }
    }
}

fn assert_complete_card(card: &str, kind: &str, recipient: &str) {
    for field in [
        format!("- Payment wallet: {WALLET}"),
        format!("- Payment recipient: {recipient}"),
        "- Payment network: X Layer".to_string(),
    ] {
        assert!(card.contains(&field), "missing {field}: {card}");
    }
    if kind == "auto_renew" {
        for field in [
            "- Plan: NewsLiquid",
            "- Renewal amount: 2 USDT per month",
            "- Renewal periods: 12 (1 month each)",
            "- First charge: 2027-01-15 12:00 UTC",
            "- Payment authorization cap: 30 USDT",
            "No charge is made now.",
            "To confirm authorization, reply: Enable automatic renewal",
            "24 USDT for this plan and 6 USDT in existing commitments",
        ] {
            assert!(card.contains(field), "missing {field}: {card}");
        }
    } else {
        for field in [
            "- Product: NewsLiquid",
            "- Authorized payment amount: 2 USDT",
            "- Quote expires: 2026-12-16 12:00 UTC",
            "Do you confirm authorization and payment?",
        ] {
            assert!(card.contains(field), "missing {field}: {card}");
        }
        assert_eq!(
            card.contains("This purchase buys one month only."),
            kind == "subscription"
        );
    }
}

fn displays_full_recipient(kind: &str) {
    let mut agent = MockAgent::new(vec![(
        "prepare",
        Validation::Valid(snapshot(kind, RECIPIENT)),
    )]);
    agent.prepare();
    let Event::Card(card) = &agent.trace[1] else {
        panic!("expected full confirmation card")
    };
    assert_complete_card(card, kind, RECIPIENT);
    agent.attempt_sign();
    assert_eq!(
        agent.trace.len(),
        2,
        "no consent must mean no signer or extra validation call"
    );
    assert!(agent.responses.is_empty());
}

fn replaces_card_before_new_consent(kind: &str) {
    let old = snapshot(kind, RECIPIENT);
    let fresh = snapshot(kind, NEW_RECIPIENT);
    let mut agent = MockAgent::new(vec![
        ("prepare", Validation::Valid(old)),
        (
            "before-sign",
            Validation::Failed {
                code: "payment_terms_changed",
                evidence: Evidence::OtherOrUnknown,
            },
        ),
        ("prepare", Validation::Valid(fresh.clone())),
        ("before-sign", Validation::Valid(fresh)),
    ]);
    agent.prepare();
    agent.confirm(1);
    agent.attempt_sign();
    assert_eq!(
        agent.trace[4],
        Event::Failure("Payment terms validation failed. Authorization has stopped.".to_string())
    );
    assert_eq!(agent.trace[5], Event::Validate("prepare"));
    let Event::Card(card) = &agent.trace[6] else {
        panic!("expected replacement card")
    };
    assert_complete_card(card, kind, NEW_RECIPIENT);
    assert!(!card.contains(RECIPIENT));
    let awaiting_consent = agent.trace.len();
    agent.attempt_sign();
    agent.confirm(1); // stale confirmation cannot authorize the new card
    agent.attempt_sign();
    assert_eq!(agent.trace.len(), awaiting_consent);
    assert!(!agent.trace.iter().any(|e| matches!(e, Event::MockSign(_))));
    agent.confirm(2);
    agent.attempt_sign();
    assert_eq!(
        &agent.trace[awaiting_consent..],
        &[
            Event::Consent(2),
            Event::Validate("before-sign"),
            Event::MockSign(NEW_RECIPIENT.to_string())
        ]
    );
    assert!(agent.responses.is_empty());
}

macro_rules! purchase_scenarios {
    ($display:ident, $change:ident, $kind:literal) => {
        #[test]
        fn $display() {
            displays_full_recipient($kind);
        }
        #[test]
        fn $change() {
            replaces_card_before_new_consent($kind);
        }
    };
}

purchase_scenarios!(
    quota_card_shows_full_recipient,
    quota_recipient_change_requires_new_consent,
    "one_time"
);
purchase_scenarios!(
    single_month_card_shows_full_recipient,
    single_month_recipient_change_requires_new_consent,
    "subscription"
);
purchase_scenarios!(
    first_renewal_card_shows_full_recipient,
    first_renewal_recipient_change_requires_new_consent,
    "auto_renew"
);

#[test]
fn classified_and_unknown_failures_never_offer_confirmation_or_sign() {
    let cases = [
        ("recipient missing", Evidence::RecipientMissing, true),
        ("recipient invalid", Evidence::RecipientInvalid, true),
        ("recipient mismatch", Evidence::RecipientMismatch, true),
        ("payment_quote_mismatch", Evidence::OtherOrUnknown, false),
        ("payment_identity_mismatch", Evidence::OtherOrUnknown, false),
        ("payment_validation_failed", Evidence::OtherOrUnknown, false),
        ("amount mismatch", Evidence::OtherOrUnknown, false),
        ("network mismatch", Evidence::OtherOrUnknown, false),
        ("asset mismatch", Evidence::OtherOrUnknown, false),
        ("unknown", Evidence::OtherOrUnknown, false),
    ];
    for (code, evidence, recipient_specific) in cases {
        for kind in ["one_time", "subscription", "auto_renew"] {
            for after_confirmation in [false, true] {
                let mut responses = vec![];
                if after_confirmation {
                    responses.push(("prepare", Validation::Valid(snapshot(kind, RECIPIENT))));
                }
                responses.push((
                    if after_confirmation {
                        "before-sign"
                    } else {
                        "prepare"
                    },
                    Validation::Failed { code, evidence },
                ));
                let mut agent = MockAgent::new(responses);
                agent.prepare();
                if after_confirmation {
                    agent.confirm(1);
                    agent.attempt_sign();
                }
                let expected = if recipient_specific {
                    "The payment recipient cannot be verified. Payment authorization has stopped."
                } else {
                    "Payment terms validation failed. Authorization has stopped."
                };
                assert_eq!(
                    agent.trace.last(),
                    Some(&Event::Failure(expected.to_string()))
                );
                assert!(agent.pending.is_none());
                assert!(agent.consent.is_none());
                let events = agent.trace.len();
                agent.confirm(1);
                agent.attempt_sign();
                assert_eq!(
                    agent.trace.len(),
                    events,
                    "failure must not offer an actionable card"
                );
                assert!(!agent.trace.iter().any(|e| matches!(e, Event::MockSign(_))));
                assert!(agent.responses.is_empty());
            }
        }
    }
}
