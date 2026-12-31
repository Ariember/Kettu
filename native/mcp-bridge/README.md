# kettu-mcp-bridge

Carries an MCP client that speaks only stdio, such as an ACP agent, to a server Oinas runs. Oinas
hands the client one bridge per server:

```text
kettu-mcp-bridge mcp connect <server> --agent <agent>
```

with `KETTU_MCP_URL` (Oinas's loopback MCP service, `http://127.0.0.1:<port>`) and
`KETTU_MCP_TOKEN` (the caller's own token) in its environment. The bridge sends one HTTP request
to `/bridge/<server>` asking to upgrade to `kettu-mcp`, with the token, the folder it was started
in and the agent. After Oinas answers `101 Switching Protocols`, the connection carries the
client's newline-separated JSON-RPC both ways, unchanged.

Without that environment, as in a terminal, it reads the address and the key from `mcp-bridge.txt` in
the installed Oinas profile, then the daemon profile. For the development app or a custom profile,
pass `--data <folder>` to search only that folder.

It connects only to a loopback address. When Oinas is not running, or refuses the connection, it
writes one line to stderr and exits with status 1. It never starts Oinas.

A command run by hand, so without `--agent` and outside Oinas's sessions, is refused when Oinas has
no server of that name or the server is off. An entry in an agent's file is answered as a server with
no tools instead, so the agent still starts, and the `Kettu-Note` header of the answer says why: the
bridge writes it to stderr, and Oinas to its log.

The native desktop supports two read-only `kettu agents` commands directly over the local
`/cli/agents` endpoint. Both use the profile's private `mcp-bridge.txt` file. The status command
also works when Command line is off.

```text
kettu-mcp-bridge agents status [--data <folder>] [--json]
kettu-mcp-bridge agents list [--agent <id>] [--host local] [--data <folder>] [--json]
```

The native CLI exits with code 3 when Oinas is not running, 2 for invalid arguments, and 1 for
other failures. Compatibility bundles that include `agents-cli.cjs` and its pinned Node.js runtime
keep the full command set.

Run `cargo build --locked --release` in this directory to build the standalone executable.
The optional `node native/mcp-bridge/build.mjs <folder>` wrapper builds and copies it to a folder.
