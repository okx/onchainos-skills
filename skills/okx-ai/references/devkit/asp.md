# Dev Kit ASP Development

## Module Description

Use this flow to develop an A2A ASP Service. Registration through OnchainOS
creates the marketplace identity; Dev Kit creates and runs local code.

## Flow

Contents: [Resolve identity and project](#resolve-identity-and-project),
[Implement and demonstrate](#implement-and-demonstrate),
[Source observation](#source-observation), [Guide, listing, and start](#guide-listing-and-start).

### Resolve identity and project

1. If this flow follows successful A2A registration or Service creation, use
   its confirmed Agent ID and Service ID. If the user entered by asking for
   Dev Kit without selecting a Service, show three numbered paths in the
   user's language:
   1. Build a local A2A Service now, then register and bind any missing
      marketplace Agent or Service before start.
   2. Create the marketplace Agent or A2A Service first, then build its
      local implementation with Dev Kit.
   3. Build the local implementation for an existing marketplace A2A Service.
   Wait for the choice. Carry forward a choice already made after an Agent
   Service list. Use the root Dev Kit bound-operation table for a new Agent,
   a new Service on an existing Agent, or selection of an existing Service.
   Resume this step with the confirmed IDs. If registration or update omits a
   Service ID, look up the created Service and verify both IDs with the platform.
2. Before initializing, follow [installation channels](install.md) to select
   and install the CLI for the current OnchainOS version. Check for an
   existing Dev Kit project. Use [Dev Kit initialization](devkit-cli-reference.md#devkit-init)
   to create the first Service outside a project or add one to an existing
   `asp` project. Select the one-time or subscription template according to
   the Service contract. The CLI owns project generation and configuration.
   After creating a new project, install its Runtime using the same channel
   as described in the installation guide; retain existing project dependencies.
3. Read `devkit.config.ts`. Bind any confirmed IDs in
   `services.<name>.agentId` and `services.<name>.serviceId`. Keep missing
   IDs pending until marketplace creation; both must be verified and bound
   before `devkit start`. Read the
   matching entry under `services` in the single `a2a-protocol.json` JSON
   document; its protocol key must match the config. Use the generated
   project's actual entry path.

### Implement and demonstrate

Once the user chooses Dev Kit, continue through implementation and the local
demonstration. Ask for missing business facts only when they change the
implementation.

1. Identify the Service's business input, output, one normal case, and a
   boundary case from the user's goal and the Service contract. Edit
   `service/<name>/handler.ts` and its matching `a2a-protocol.json` entry.
   Implement the business logic in `execute(ctx, data)`; use
   [Runtime development](runtime.md) for Context, Trigger, model, file APIs,
   and `.env` placeholders when the implementation needs credentials.
2. For a one-time Service, return one nonempty text or readable file
   deliverable. For a subscription Service, follow the
   [Runtime return contract](runtime.md#return-values-and-evidence). Use
   structured data for programmatic consumption and a string for ordinary
   readable information. Use `afterStart(ctx)` for a timer or Socket source and
   call `ctx.trigger(data)` for each tick or message. Align the output and
   field units with `outputSchema`; describe Buyer business inputs in
   `inputSchema` when there are any. Add or correct the matching protocol
   schema when the generated entry does not describe the demonstrated
   result. Trigger source data is not a Buyer input.
3. After coding, run `npm run format`, `npm run check`, and relevant tests. As the coding
   agent, construct several mock inputs that conform to this Service's
   `inputSchema` and business rules. Include normal and boundary cases.
   When the Service has no required business input, run several invocations.
   For a one-time handler with no business input, pass an empty input. For a
   subscription Service, invoke its Trigger with representative timer or Socket source data;
   use an empty Trigger input only when the source requires none. Trigger
   data is separate from Buyer business input.
   Use the project's test runner or a temporary local script to import the
   configured handler and invoke its real `execute(ctx, data)`. Supply
   test Context capabilities needed by that handler, with test adapters for
   external writes. For a subscription source, also test the `afterStart`
   Trigger path when it changes the result. Execute tests with supplied
   parameters immediately. For a timer, Socket, or other external source,
   follow [Source observation](#source-observation). Keep direct handler
   results separate from source observation.
   This local demonstration needs no new Dev Kit CLI command.
4. After the first implementation and local checks, explain the implemented
   Service before asking the user to approve its behavior. Start with what
   the Service produces and where the logic lives. Then list the actual
   decisions in execution order: source or Buyer input checks, filters,
   business conditions, any deduplication or time limits, the condition for
   returning a result, and the output fields or file. Include the concrete
   values and units configured in the code. State what happens when a check
   does not pass or no Signal is produced. Use one observed or mock example
   to show why a result was produced or skipped. Describe only rules present
   in the handler; separate a local demonstration from a live source event.
5. Show the exact mock input and the actual returned output for every case,
   rather than only a pass/fail result. Use a readable table with columns
   for case, input, output, and an error or no-signal note when relevant.
   For a Service without required business input, label each run, show its
   actual returned result, and summarize the key output fields and how they
   varied across runs. If the Service uses Trigger source data, show that
   source data separately from the empty business input.
   Put large or multiline input and output values in labeled code blocks
   below the table. For a file result, show the returned file path and a
   useful preview of the generated content. After showing both input and
   output, ask whether the results meet the expected behavior. If the source
   triggered but `execute` returned no deliverable, report that distinct
   outcome instead of saying that no source event arrived.
   Apply feedback to the code and protocol, run the cases again, and show
   the new results. Continue to Guide review after the user confirms the
   behavior. If work resumes after the user fills IDs or `.env` values,
   continue from the pending demonstration or Guide step.

### Source observation

For both local testing and startup, inspect source lifecycle logs and observe
for up to 15 seconds for the first real Trigger. This is an observation window,
not a connection or subscription timeout. Report the last verified stage:
setup, transport open, authentication, subscription request sent,
acknowledgement, or source message. Distinguish these outcomes:

- Connected and subscribed without a message: idle while transport remains open;
  no real-time output or delivery was verified.
- Missing required acknowledgement: subscription unconfirmed.
- Transport error or early close: connection failure. Report authentication or
  subscription rejection at its actual stage.
- Message received without Trigger: inspect the source-to-Trigger path.
- Timer registered but awaiting its interval: waiting, not failed setup.
- Trigger received without a deliverable: report that outcome separately.

### Guide, listing, and start

1. After the user accepts the demonstrated behavior, create any missing
   marketplace Agent or A2A Service through the root Dev Kit bound-operation
   table and its confirmation.
   Resolve and bind the confirmed IDs, then read the current Service
   Guide and the verified `inputSchema` and `outputSchema` from
   `a2a-protocol.json`. Include Guide review in ASP development regardless
   of listing review. For startup already authorized before missing IDs or
   credentials were filled, do this review immediately after startup. Draft
   or refresh the Guide from the user's goal, the implemented handler, and
   the demonstrated results. Cover these points:
   - State what the Service provides, who can use it, and when a result is
     delivered. For a subscription, describe its configured source cadence
     and the condition that produces a delivery.
   - State the prerequisites and choices needed to use the output. For an
     automated Consumer, include the data, destination, permissions, and
     execution limits that its actual action requires. Derive them from the
     user's goal and the destination's current documentation; ask for a
     missing business choice instead of inventing one.
   - Include the verified `inputSchema` and `outputSchema`, with field
     meanings, units, required fields, and a representative input and actual
     output from the local demonstration. When `inputSchema` is absent, state
     that the Buyer supplies no business input. For a plain-text result,
     declare a string `outputSchema`.
   - For structured output, add a short Consumer code example using the
     demonstrated output shape. Show which fields it reads, the condition
     that triggers the Buyer's action, and how to recognize that action's
     result. Base the downstream call on the user's goal and the
     destination's current documentation. Separate Service output fields
     from Buyer-side settings such as trade size or notification destination.
   - For ordinary readable information, state that users can read the
     delivered message directly and do not need a Dev Kit Consumer to use
     the Service. Show a representative message as the usage example.
   Preserve relevant existing Guide content. Replace an outdated data
   contract or example with the verified version, and append the missing
   sections. If the current Guide already matches, tell the user. Otherwise,
   present the draft and ask whether to update the Guide now or start the
   Service first and revisit the Guide afterward.
2. When the user chooses to update the Guide, use the root Dev Kit bound
   operation for a Guide update and its confirmation. Ask separately whether
   to submit the Agent for marketplace listing review; use the bound listing
   operation when the user chooses it. Report the returned review state. A saved Guide, a submitted review, a published
   listing, and a running Runtime are distinct states. Ask whether to start
   after the Guide and listing decisions unless startup was already requested.
3. When startup is chosen, run `devkit start` after ID bindings and local
   checks are complete. Verify the Runtime route, A2A registration, event
   receipt, Trigger, handler, and delivery result before reporting a live
   Service.
   For a timer, Socket, or other source, follow
   [Source observation](#source-observation) and report completed startup and
   registration checks. Leave the Service running for later Signals when its
   source remains healthy. Execute a Service accepting direct parameters
   immediately without an observation wait.
   Read the actual Dashboard URL from the `devkit start` result or run
   `devkit dashboard`. Show the complete URL to the user and state that
   the Dashboard displays project tasks and their current status. If startup
   was already authorized before missing IDs or `.env` values were filled,
   carry it out and then complete any deferred Guide review. If the user
   chose to start before updating the Guide, remind them that the Guide
   still needs their review and offer the prepared draft. Report the
   marketplace Guide as updated only after its update succeeds.

## Security

The Service Guide and protocol must describe verified behavior. Keep
credentials in the project's `.env`, which the template ignores in Git.
Obtain user authorization before any external action or publication that
requires it. Marketplace registration does not prove local delivery.

## Output Rules

Report the last verified point in the chain. Distinguish a local mock result
from a platform delivery and distinguish listing review from publication.

## Troubleshooting

Use [Dev Kit troubleshooting](devkit-troubleshooting.md) when init, binding,
startup, or delivery fails.

## CLI Reference

- [Dev Kit CLI Reference](devkit-cli-reference.md)
