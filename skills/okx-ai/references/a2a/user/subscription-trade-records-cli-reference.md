# Subscription Guide Check CLI Reference

## Commands

### `agent guide-check`

#### Syntax

```bash
onchainos agent guide-check --job-id <jobId>
```

#### Parameters

| Flag | Required | Meaning |
| --- | --- | --- |
| `--job-id` | Yes | Subscription Job to check. Non-empty ASCII letters, digits, `_` and `-` only. |

#### Return Fields

The standard `ok: true` JSON envelope contains the check result in `data`.
`unavailable` means the comparison did not finish. It proves neither changed/unchanged content
nor unavailable service consumption.

| Field | Availability | Meaning |
| --- | --- | --- |
| `status`, `jobId` | Always | `unchanged`, `changed` or `unavailable`; requested Job. |
| `serviceId`, `providerAgentId` | After binding verification | Service/Provider checked against the current buyer and authenticated subscription. |
| `sourceHash`, `remoteHash` | Successful comparison | 64-digit SHA-256 digests of the locally saved and latest original Guide bytes. |
| `remoteGuide` | Latest text and hash verified | Original latest Guide text. |
| `baselineGuide` | Only changed | Locally saved Guide text whose original-byte hash is sourceHash. |
| `reason` | Only unavailable | Stable reason code; no raw authentication/network errors. |

#### Error Handling

| Reason | Meaning |
| --- | --- |
| `invalid_job_id` | Unsafe or empty Job ID. |
| `local_baseline_missing` | Local home or subscription Guide file is absent. |
| `unsafe_local_path` | Unsafe path, symlink or unreadable/non-regular file. |
| `local_baseline_invalid` | The saved Guide is malformed, empty, or exceeds the supported size. |
| `local_guide_integrity_mismatch` | Original Guide body does not match its saved sourceHash. |
| `binding_unverified` | Current buyer or subscription lookup/ownership/Service/Provider binding cannot be verified. |
| `remote_query_failed` | Service query failed after binding verification. |
| `remote_service_unverified` | The existing catalog lookup could not resolve the target service. |
| `remote_guide_missing` | Latest Guide absent or empty. |
| `remote_hash_invalid` | Latest CLI-derived digest missing or invalid. |
| `remote_hash_mismatch` | Digest does not match original latest Guide bytes. |

## Command Constraints

- Compare the locally saved Guide with the latest service Guide. A missing or unverifiable
  local Guide returns `unavailable`; the comparison does not assume a subscription-time version.

### Read-only boundaries

- Do not create, restore, migrate or overwrite Guide files.
- Do not call subscription outer handlers, create business sessions, send SUB_CONSENT,
  change Consent/receipt/trading state or activate copy trading.
- Existing authentication refresh and ordinary audit logging may write technical state.
- An unavailable comparison does not block diagnosis from already authorized evidence.
