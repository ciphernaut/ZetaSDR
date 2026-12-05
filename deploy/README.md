# Deploying a node

This folder holds the supported example of a deployed node: `deploy/pi`, for a Raspberry Pi at the antenna.

`deploy/pi` has a systemd unit, an environment file, a build script and a smoke test. See
[deploy/pi/README.md](pi/README.md). Copy `deploy/pi` as a starting point for your own host.

A host's own scripts are the operator's, and are not published. Such scripts say where its node
runs, hold its secrets, and say how it is updated.

To register an MCP server with Claude Code, copy `.mcp.json.example` to `.mcp.json` in the
repository root, and change the URL.

## Related

- [Install a node](../docs/how-to/install.md): run the unit on any Debian or Ubuntu host.
- [Secure a node](../docs/how-to/secure-a-node.md): the secret, and the listen address.
- [Connect an MCP client](../docs/how-to/connect-an-mcp-client.md).
