# Dev Kit Installation

## Flow

Before initializing, run `onchainos --version`. Use the formal channel by
default. Use beta only when the user explicitly requests beta or the version
output contains `beta` (case-insensitive). The `--dev` flag alone does not
select beta. If the version cannot be read and the user did not request beta,
use the formal channel.
Select the Dev Kit CLI:

- Beta version: `npm install -g @okxweb3/onchainos-devkit@beta`
- Formal version: `npm install -g @okxweb3/onchainos-devkit@latest`

After creating a project, install its dependencies from the project root:

- Beta version: `npm install @okxweb3/onchainos-devkit-runtime@beta`
- Formal version: `npm install` using the generated template unchanged.

If the selected package tag is unavailable, report the error instead of
switching channels. Preserve existing project dependencies unless the user
requests a change.
