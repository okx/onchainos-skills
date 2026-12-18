const BILLING: &str =
    include_str!("../../skills/okx-mcp-services/references/newsliquid/billing.md");

fn card_after(label: &str) -> &'static str {
    BILLING
        .split_once(label)
        .expect("confirmation section")
        .1
        .split_once("```text\n")
        .expect("text card")
        .1
        .split_once("```")
        .expect("closed card")
        .0
}

#[test]
fn purchase_card_separates_wallet_recipient_and_current_order_payment() {
    let card = card_after("Single month or one-time quota package:");
    let fields = [
        "- Product:",
        "- Payment wallet:",
        "- Payment recipient: {full validated recipient address}",
        "- Payment network:",
        "- Authorized payment amount: {this order's amount and currency}",
        "- Quote expires:",
    ];
    let positions: Vec<_> = fields
        .iter()
        .map(|field| card.find(field).unwrap())
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(card.contains("This purchase buys one month only."));
    assert!(card.contains("It does not enable automatic renewal"));
    assert!(card.contains("Do you confirm authorization and payment?"));
    assert!(!card.contains("authorization cap"));
    assert!(!card.contains("orderId"));
}

#[test]
fn renewal_card_discloses_recipient_schedule_and_cap_without_immediate_charge() {
    let card = card_after("Independent automatic-renewal authorization:");
    for term in [
        "- Payment wallet:",
        "- Payment recipient: {full validated recipient address}",
        "- Payment network:",
        "- Renewal amount: {amount and currency} per month",
        "- Renewal periods: 12 (1 month each)",
        "- First charge: {current plan's actual expiry time and timezone}",
        "- Payment authorization cap: {actual maximum authorized amount and currency}",
        "No charge is made now.",
        "To confirm authorization, reply: Enable automatic renewal",
    ] {
        assert!(card.contains(term), "renewal card missing: {term}");
    }
    assert!(BILLING.contains("If the overall cap includes existing commitments"));
    assert!(BILLING.contains("do not imply the cap is the immediate charge"));
}

#[test]
fn invalid_or_changed_recipient_stops_authorization_and_requires_fresh_consent() {
    assert!(BILLING.contains("prepare snapshot's validated `accepted.payTo`"));
    assert!(BILLING.contains("Do not use a catalog address or a service name as a substitute"));
    assert!(!BILLING.contains("Omit recipient addresses"));
    assert!(!BILLING.contains("omit them only from routine user-facing copy"));
    assert!(BILLING
        .contains("The payment recipient cannot be verified. Payment authorization has stopped."));
    assert!(BILLING.contains("only when authoritative evidence clearly identifies a missing, invalid or mismatched `payTo`"));
    assert!(BILLING.contains("Payment terms validation failed. Authorization has stopped."));
    assert!(BILLING.contains("including an unknown cause"));
    assert!(BILLING.contains("error alone does not identify a recipient problem"));
    assert!(BILLING.contains("For both failure categories, do not show an actionable confirmation card or call the signer"));
    assert!(BILLING
        .contains("Stop the old authorization on any difference, including a changed recipient"));
    assert!(
        BILLING.contains("render the complete confirmation card again and obtain fresh consent")
    );
}

#[test]
fn unknown_outcomes_query_original_order_and_completion_requires_verified_rights() {
    assert!(BILLING.contains("Read the original order and quota after submission"));
    assert!(BILLING.contains(
        "`paymentStatus=paid`, `fulfillmentStatus=completed` and the rights are verified"
    ));
    assert!(BILLING.contains("do not create a replacement order, sign again or resubmit payment while the outcome is unknown"));
    assert!(BILLING.contains("Read the original renewal order and account status after submission"));
    assert!(BILLING
        .contains("only after the order is `authorized` and the account renewal is `active`"));
    assert!(BILLING.contains("Apply the same status-only rule for unknown outcomes"));
}
