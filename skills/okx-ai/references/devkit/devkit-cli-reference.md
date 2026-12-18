# Dev Kit CLI Reference

## Commands

Use [init](#devkit-init) for a project or definition,
[list](#devkit-list) for local bindings,
[start](#devkit-start), [stop](#devkit-stop), or
[restart](#devkit-restart) for the Runtime daemon, and
[dashboard](#devkit-dashboard) for its URL. See [update](#devkit-update),
[Command Constraints](#command-constraints) for project selection and Runtime
settings, and [Troubleshooting](#troubleshooting) for failures.

### `devkit init`

#### Syntax

```bash
devkit init --type project
devkit init --type service
devkit init --help
```

#### Parameters

`--type project` creates a project and its first definition outside an
existing project. `--type service` adds a definition in a project root.
`--role` accepts `asp` or `user`; an existing project keeps its saved
role. `--template` accepts `a2a-one-shot-service`,
`a2a-subscribe-service`, or `a2a-subscribe-consumer`. The CLI also
accepts `--projectName`, `--serviceName`, `--description`,
`--modelProvider`, `--agentId`, `--serviceId`, and
`--providerAgentId` for a Consumer. Missing IDs may be filled in
`devkit.config.ts` before start.

#### Return Fields

The result names the project, handler, template, and any missing identity
bindings. Read the generated `devkit.config.ts` and handler to locate
the actual definition.

#### Error Handling

For a role conflict, choose a project with the requested role. For an
existing target path or duplicate definition, inspect the current
project before trying a new name.

### `devkit list`

#### Syntax

```bash
devkit list
```

#### Return Fields

Shows local definitions from `devkit.config.ts`. Use OnchainOS
records for marketplace Service and Job status.

### `devkit start`

#### Syntax

```bash
devkit start
devkit start --serviceName <local-service-name>
```

#### Return Fields

Starts this project's Runtime daemon. The result includes the complete
Dashboard URL when Runtime has published its address.

### `devkit stop`

#### Syntax

```bash
devkit stop
devkit stop --serviceName <local-service-name>
```

#### Return Fields

Stops this project's Runtime daemon.

### `devkit restart`

#### Syntax

```bash
devkit restart
devkit restart --serviceName <local-service-name>
```

#### Return Fields

Restarts this project's Runtime daemon after code or `.env` changes.

### `devkit dashboard`

#### Syntax

```bash
devkit dashboard
```

#### Return Fields

Prints the reachable Dashboard URL for this project. The Dashboard displays
project tasks and their current status.

### `devkit update`

#### Syntax

- Check versions and release notes: `devkit update check --json`
- Update the global CLI: `devkit update cli --json`
- Update the project Runtime: `devkit update runtime --targetVersion "$targetVersion" --json`

#### Parameters

`--targetVersion` pins the exact version returned by the check as `runtime.latestVersion`.

## Command Constraints

### Project selection

Project commands accept `--projectRootDir <path>`. When omitted, they search
the terminal's current directory and its parents. From an unrelated directory,
select the project explicitly; the CLI does not select the last started project.
The generated project requires Node.js 22.18 or newer; the CLI package requires
Node.js 22.14 or newer. The `devkit` executable is installed separately.

### ASP Service selection

For an ASP project, `start`, `stop`, and `restart` accept `--serviceName`
to control one local Service. Without it, the command controls the project.
A bare `--serviceName` opens a selection when supported by the installed CLI.

### Runtime environment

The generated `.env` contains comments and no active settings. Set
`isDev=true` when OnchainOS commands should use development mode,
then restart. Runtime locates `okx-a2a` on `PATH` or through
`OKX_A2A_BIN`. Runtime logs are grouped by project under
`~/.devkit/logs/projects/`.

## Troubleshooting

Use [Dev Kit troubleshooting](devkit-troubleshooting.md) to diagnose
startup, registration, routing, and handler failures.
