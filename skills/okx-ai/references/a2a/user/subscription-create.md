# Subscription Creation

## Module Description

Enter from `create-prepare.md` only when the authoritative payload supports a
subscription. Complete `create-guide.md` when a non-blank Guide is present.
Retain any collected Guide Consent for the final card below without asking for
a separate confirmation. One-time tasks never configure automatic copy-trading.

## Flow
### Copy-trade execution choice

If the Guide asks about automatic copy-trading and the user enables it, show
the prompt below in the user's language unless they already chose a path.
Wait for an explicit choice. If their answer about enabling copy-trading is
unclear, clarify it before continuing.

> When a trade signal comes in, how would you like to copy the trade?
>
> - **Let the Agent copy trades (OnchainOS Agent).** When a signal comes in,
>   the Agent uses the settings you confirm to decide whether to place an
>   order. Keep the Agent online while copy-trading is on.
> - **Copy trades in the background on your computer (Dev Kit Runtime).**
>   I'll help you set up the program and start it after you confirm. Once it's
>   running, it can keep copying trades even if you close the Agent, as long
>   as your computer stays on and online and the program keeps receiving
>   signals.
>
> After you choose, I'll use the service guide to confirm settings with you,
> such as which account to use and how much to trade each time.
> [Read the official OKX.AI user guide](https://web3.okx.com/zh-hans/onchainos/dev-docs/okxai/user).

| Confirmed choice | Local mode |
|---|---|
| OnchainOS Agent | `guide_direct` |
| Dev Kit Runtime | `signal_only`; the Consumer runs separately |
| Copy-trading declined, or no Guide question | `signal_only`; do not ask for a path |

**NEVER**: Use `guide_direct` without an explicit OnchainOS Agent choice — it
allows the Agent to act on future signals. Dev Kit setup or startup failure
does not authorize a fallback.

### Business data and confirmation

Derive `title` (≤30 characters) and Description (≤4096 characters) from the
selected Service and the User's confirmed Guide answers. They are required
subscription fields, not ASP configuration and not merely a local record. Do
not ask the User to supply them when they can be derived; ask only when a
required value is ambiguous or cannot be formed safely. Never require the User
to write a task/subscription description of any minimum length, including more
than 20 characters; the one-time-task 20–2000-character rule does not apply.
Collect explicit Service inputs and attachments. Ask exactly one subscription
preference question: whether to enable auto-renew, and retain the User's
explicit answer as `autoRenew`. Render this single-subscription confirmation as
a field list. Render [Subscription Creation Confirmation](#subscription-creation-confirmation).
Continue only after that final confirmation and the one-time communication
check defined by `create.md`.

### Payment token rules

- With `resumeContext.serviceTokenAddress`, pass the same address on
  `create-subscribe` through recovery. A funding target must not replace it.
- Otherwise omit `--service-token-address` for automatic selection.
- To change an explicit payment token, restart creation confirmation with the
  new choice.
- Use the receipt's actual payment token and amount for trial conversion,
  renewal, grace retries and restarting auto-renew.

### Create subscription

After final confirmation and the communication check, apply the selected mode:

1. Verify the selected Buyer is the CLI's resolved User Agent. Read the local
   mode using the [Consumer start checks](../../devkit/consumer.md#start-and-observe)
   for the record path and identity checks.
2. Reuse a verified matching mode. If the record is absent or incomplete, run
   `onchainos agent subscription-execution-config-set --service-id <payload.serviceId> --execution-mode <mode>`
   without `--replace`. Verify the returned Agent, Service, and mode.
3. If an existing mode conflicts, explain that changing it affects other
   subscriptions for the same Buyer Agent and Service. Stop on a conflict,
   unreadable state, or failed save; do not create with an unverified mode.

Then call:

```bash
onchainos agent create-subscribe \
  --service-id <payload.serviceId> \
  --service-token-amount <payload.subscriptionInfo.feeAmount> \
  [--service-token-address <resumeContext.serviceTokenAddress>] \
  --auto-renew <retained-autoRenew> \
  --title <title> \
  --description <confirmed-description> \
  --provider-agent-id <payload.providerAgentId> \
  --service-interval <payload.subscriptionInfo.interval> \
  [--service-params <confirmed-non-empty-JSON>] \
  [--file <attachment> ...] \
  [--service-guide '<exact serviceGuide>' \
   [--service-guide-hash '<exact serviceGuideHash>'] \
   --guide-consent-json '<confirmed Consent JSON>'] \
  --format json
```

The CLI owns Guide execution-profile persistence and broadcast activation.
`type` and `bizType` must both be 204.

On success, retain the execution choice and follow `watch_task` and
[the post-creation handoff](subscription-manage.md#post-creation-handoff).

## Output Rules
### Subscription Creation Confirmation

```markdown
### Subscription Creation Confirmation

- Subscription Name: {title}
- Subscription Description: {confirmedDescription}
- Provider: {providerAgent}
- Service Price: {feeAmount} USD / {interval}
- Trial: {trialDisplay}
- Auto-Renew: {OnOrOff}
- Copy-trade execution: {OnchainOS Agent or Dev Kit Runtime} *(only if enabled)*
- Service Guide Consent: {guideConsent} *(only when the Guide is non-blank)*

{payload.creationConfirmation}
```

Render attachments below the field list. Do not show Service Parameters or
internal follow-trade parameters. Omit the Service Guide Consent item when the
Guide is blank; otherwise preserve every collected Guide field and
User-authored value without rewriting them. Do not show a standalone Guide or
payment confirmation. If Dev Kit Runtime was chosen, say that automatic
copy-trading starts only when the Consumer is running. Do not expose internal
mode names or defaults. This card owns the one explicit final
confirmation for the subscription, displayed payment, and exact Guide Consent.
Any edit to a displayed fact or Guide answer invalidates that confirmation and
requires the complete updated card again.

### Payment display

- Render zero service price as `Free`.
- For paid creation, show the specified token when an explicit payment
  constraint is present. Otherwise show the payment order USDC → USDG → USDT.

## Troubleshooting

### Insufficient balance

If creation returns `select_funding_token` or `fund_selected_token`, enter
`create-prepare.md` with `payload.resumeContext` and retain the pending task inputs.
Funding recovery returns to this confirmation card; it never creates automatically.
