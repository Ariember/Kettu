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

`kettu-mcp-bridge agents <subcommand>` is the desktop app's `kettu agents`: it runs the adjacent
`agents-cli.cjs` using the bundled Node.js runtime (`node.exe` on Windows, `node` on Unix, or the
development `node.path` pointer). The app shows the whole command once Command line is on; nothing
is added to `PATH`.

`node native/mcp-bridge/build.mjs <folder>` builds it for this computer with Cargo and copies it
into the folder; `tools/install/device-helpers.mjs` puts it among the app's helpers.
