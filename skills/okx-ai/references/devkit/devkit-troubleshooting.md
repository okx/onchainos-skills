# Dev Kit Troubleshooting

## Failure Diagnostics

### Identity or project mismatch

Read the actual project `devkit.config.ts`. Compare role, Agent ID,
Provider Agent ID, Service UUID, entry path, and ASP protocol key with
current OnchainOS records. A numeric search `sid` is not the Service
UUID. For a Consumer, confirm the selected subscription Job is active.

### Start or daemon failure

Read the `devkit start` error and this project's logs under
`~/.devkit/logs/projects/`. Check the `okx-a2a` executable, Runtime
address, and project bindings. `devkit dashboard` returns the actual
Dashboard URL. Process startup alone does not prove daemon registration.

### Event or business failure

Trace one Job through OnchainOS status, A2A receipt, Runtime
`/v1/event`, Inbox, Trigger, invocation, delivery/effect, and external
receipt. For an ASP, check the Service binding and active platform Jobs.
For a Consumer, check Buyer and Provider bindings and parse the actual
message envelope before business JSON. Report the last confirmed node
and the missing next node.

If an external action fails or its result is still unverified after the
destination status check, prepare a support summary from the available
records:

| Field | Evidence |
| --- | --- |
| Correlation | Job, delivery, Consumer invocation, client order, and destination order IDs |
| Destination | Account identifier, environment, instrument, and action type |
| Parameters | Submitted size and available execution parameters |
| Timing | Signal, invocation, and action timestamps |
| Result | Last confirmed stage, receipt status, and destination error code or failure reason |
| Versions | Dev Kit Runtime and destination CLI or SDK versions |

Mark missing fields as unavailable. Keep credentials and raw payloads out
of the summary. Use the technical error code in the support summary and
explain the impact and any unverified outcome to the user in plain language.

## Recovery

### Unknown external result

Use the saved action ID and destination receipt to establish whether the
action completed. Reconcile the result before trying another side effect.
After fixing a delivery failure, verify with a new event and keep the old
failure record for diagnosis.
