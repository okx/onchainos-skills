# Agent and Service output templates

## Module Description

Shared Agent/Service templates and display rules.


## Output Rules
### Localize

Localize all labels, headings, and static display text to the user's language; keep service-provided values verbatim.

### Service value display

- Show missing values as `—`.
- Show `serviceDescription` verbatim and `serviceType` unchanged (`A2MCP` or `A2A`).
- For `fee` / `subscription`: `"0"` → localized Free; positive `"N"` → `N USD` / `N USD / month`, respectively. Map `freeTrial: "72"` to `3 days`.
- In create confirmations and update diffs, show non-blank `serviceGuide` verbatim; otherwise omit it.
- Create confirmations and update diffs **MUST** omit `reqExample`. Explicit inspection **MUST** omit blank values and `{}`.

### Service table

```markdown
| # | Name | Type | Fee | Free trial | Description |
|---|---|---|---|---|---|
| 1 | <serviceName> | <serviceType> | <fee> | <freeTrial> | <serviceDescription> |
```

#### Rules

- Apply [Service value display](#service-value-display).
- Number services sequentially across Agent tables.
- Merge `Fee` and `Subscription` as `Fee`.
- Omit `Free trial` when every service in the table is `A2MCP`.
- Never display the `Endpoint` column.
- For remaining columns, omit a column only when all of its values are `—`; otherwise
  display it.
- Never display `serviceGuide` or internal Service UUIDs.


## Flow
### Agent Service group

```markdown
### <asp.aspName> (Agent ID: <asp.aspAgentId>) | Rating <asp.rating> | Sold Count <asp.soldCount>
```

#### Rules

- Follow the heading with the `Service table` and all its rules.


### Dev Kit follow-up intent for Agent service lists

When the user requests Dev Kit development or asks about next steps after an
ASP Agent Service list, show a numbered choice set below the table. Describe the actions, not an open question about what
the user wants to do with Dev Kit. Localize the choices to the user's language
and refer to the selected Agent or Service when clear from the query.

- When the list contains an A2A Service, offer:
  1. Build and test that Service's local implementation with Dev Kit. Ask
     which Service after this choice if several A2A Services are listed.
  2. Submit the Agent for marketplace listing review with its current
     Services, without Dev Kit development now.
- When the complete Service list has no A2A Service, offer:
  1. Build a local A2A Service with Dev Kit now, then create and bind its
     marketplace Service before starting it.
  2. Create an A2A marketplace Service on this Agent without Dev Kit
     development. After creation, follow the normal listing-review choice.

If ownership is not established, phrase both actions conditionally and
verify ownership before an update, listing submission, or Dev Kit binding.
When `hasMore` is true and the displayed page has no A2A Service, offer to
show the next page before using the no-Service choice set.
Wait for the selection. Route Service creation through
[identity update](update.md) and review submission through
[listing](listing.md). A listing choice is an explicit user request for that
action; complete its normal checks. Offer the choice set once per response.

These choices apply to Agent profile and `service-list` results. A
`service-match` discovery result keeps its own selection flow.
