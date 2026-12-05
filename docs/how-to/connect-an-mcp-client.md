# Connect an MCP client

This page gives an MCP client, such as Claude Code, every operation of a node as a tool.

`zeta-mcp` is a stdio MCP server with one tool per operation, generated from the schema. Its
instructions are `OPERATING.md`.

## Before you start

- A node that serves its API, as in [Install a node](install.md).
- `zeta-mcp` on `PATH`, for example from `cargo install --path crates/zeta-mcp`. Or give the full path to `target/debug/zeta-mcp` in its place.
- The node's secret.

## Steps

1. Register `zeta-mcp` with Claude Code.

   ```bash
   claude mcp add zeta -e ZETA_SECRET=… -- zeta-mcp --node http://127.0.0.1:7979
   ```

2. Optionally, install `skills/zetasdr` into `~/.claude/skills/`, or into a project's `.claude/skills/`.

The skill gives Claude Code the field guide. `zeta operating-guide --skill` generates `skills/zetasdr`.

## Check the result

Claude Code lists the `zeta` server and its tools. A call of a tool such as `source_list` answers
with the node's sources.

## Related

- [Transports](../reference/transports.md): the API that `zeta-mcp` calls.
- [Secure a node](secure-a-node.md): `zeta-mcp` and the secret.
- [Operations](../../OPERATING.md): the instructions the client receives.
