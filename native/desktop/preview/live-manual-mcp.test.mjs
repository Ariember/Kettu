// Run alone with `node native/desktop/preview/live-manual-mcp.test.mjs`.
// Pure in-memory tests for manualMcpTarget and isManualMcpServer; no network,
// no child processes, and no user config files are touched.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const VALID_ID = 'manual:550e8400-e29b-41d4-a716-446655440000'

function makeManualServer(spec, overrides = {}) {
  return {
    id: VALID_ID,
    name: 'memory',
    title: 'memory',
    source: 'manual',
    version: null,
    spec,
    agents: 'all',
    on: true,
    ...overrides,
  }
}

export function verifyLiveManualMcp({
  manualMcpTarget,
  isManualMcpServer,
  parseMcpPaste,
  importedServer,
}) {
  // 1. Safe HTTP(S) specs: public HTTPS + canonical loopback HTTP(S), secret tokens only as inputs or ${ENV} refs.
  const httpsSpec = {
    type: 'http',
    transport: 'streamable-http',
    url: 'https://api.githubcopilot.com/mcp/',
    headers: [
      { name: 'Authorization', input: true, secret: true, required: true },
      { name: 'X-Workspace-Token', value: 'Bearer ${WORKSPACE_TOKEN}' },
      { name: 'X-Empty', value: '' },
    ],
  }
  assert.equal(manualMcpTarget(httpsSpec), 'https://api.githubcopilot.com/mcp/')
  assert.equal(
    isManualMcpServer(makeManualServer(httpsSpec, { name: 'github', title: 'github' })),
    true,
  )

  const sseLoopbackSpec = {
    type: 'http',
    transport: 'sse',
    url: 'http://127.0.0.1:3845/mcp?mode=readonly&version=2',
    headers: [
      { name: 'Authorization', input: true, secret: true, required: true, prefix: 'Bearer ' },
    ],
  }
  assert.equal(
    manualMcpTarget(sseLoopbackSpec),
    'http://127.0.0.1:3845/mcp?mode=readonly&version=2',
  )
  assert.equal(
    manualMcpTarget({
      type: 'http',
      transport: 'streamable-http',
      url: 'http://localhost:8080/mcp',
      headers: [],
    }),
    'http://localhost:8080/mcp',
  )
  assert.equal(
    manualMcpTarget({
      type: 'http',
      transport: 'streamable-http',
      url: 'http://[::1]:8080/mcp',
      headers: [],
    }),
    'http://[::1]:8080/mcp',
  )
  assert.equal(
    manualMcpTarget({
      type: 'http',
      transport: 'streamable-http',
      url: 'https://localhost:8443/mcp',
      headers: [],
    }),
    'https://localhost:8443/mcp',
  )

  // 2. Safe stdio specs: standard npx and uvx packages rendered as complete JSON argv.
  const npxSpec = {
    type: 'stdio',
    command: 'npx',
    args: ['-y', '@modelcontextprotocol/server-memory'],
    env: [
      { name: 'MEMORY_API_KEY', input: true, secret: true, required: true },
      { name: 'GITHUB_TOKEN', value: '${GITHUB_TOKEN}' },
    ],
  }
  assert.equal(
    manualMcpTarget(npxSpec),
    JSON.stringify(['npx', '-y', '@modelcontextprotocol/server-memory']),
  )
  assert.equal(isManualMcpServer(makeManualServer(npxSpec)), true)

  const uvxSpec = {
    type: 'stdio',
    command: 'uvx',
    args: ['-q', 'mcp-server-time==0.6.2', '--local-timezone=America/New_York'],
    env: [],
  }
  assert.equal(
    manualMcpTarget(uvxSpec),
    JSON.stringify(['uvx', '-q', 'mcp-server-time==0.6.2', '--local-timezone=America/New_York']),
  )
  assert.equal(
    manualMcpTarget({
      type: 'stdio',
      command: 'npx',
      args: ['--yes', 'mcp-remote@latest', 'https://mcp.example.com/mcp'],
      env: [],
    }),
    JSON.stringify(['npx', '--yes', 'mcp-remote@latest', 'https://mcp.example.com/mcp']),
  )
  assert.equal(
    manualMcpTarget({
      type: 'stdio',
      command: 'npx',
      args: ['-y', 'mcp-remote', '--endpoint=https://mcp.example.com/mcp'],
      env: [],
    }),
    JSON.stringify(['npx', '-y', 'mcp-remote', '--endpoint=https://mcp.example.com/mcp']),
  )

  // 3. Real parseMcpPaste + importedServer integration (in-memory only).
  const pastedJson = parseMcpPaste(
    JSON.stringify({
      mcpServers: {
        sentry: {
          url: 'https://mcp.sentry.dev/mcp',
          headers: { Authorization: 'Bearer sk-1234567890abcdef123456' },
        },
      },
    }),
  )
  assert.equal(pastedJson.length, 1)
  assert.equal(manualMcpTarget(pastedJson[0].spec), 'https://mcp.sentry.dev/mcp')
  const pastedServer = importedServer(VALID_ID, pastedJson[0], 'sentry', 'all', [])
  delete pastedServer.importedFrom
  assert.equal(isManualMcpServer(pastedServer), true)

  const pastedCli = parseMcpPaste(
    'claude mcp add --transport http linear https://mcp.linear.app/mcp -H "Authorization: Bearer lin_secret_token_999"',
  )
  assert.equal(pastedCli.length, 1)
  assert.equal(manualMcpTarget(pastedCli[0].spec), 'https://mcp.linear.app/mcp')

  const discoveredServer = importedServer(VALID_ID, pastedJson[0], 'sentry', 'all', [
    { path: '/home/user/.claude.json', agentId: 'claude-code', entryName: 'sentry' },
  ])
  assert.equal(isManualMcpServer(discoveredServer), true)

  // 4. Reject unsafe / credentialed / non-public / malformed HTTP(S) URLs and headers.
  const badHttpUrls = [
    'http://mcp.example.com/mcp',
    'http://127.0.0.2:8080/mcp',
    'http://127.1:8080/mcp',
    'http://0.0.0.0:8080/mcp',
    'http://[::ffff:127.0.0.1]:8080/mcp',
    'https://169.254.169.254/latest/meta-data',
    'https://10.0.0.1/mcp',
    'https://192.168.1.1/mcp',
    'https://[fc00::1]/mcp',
    'https://[fe80::1]/mcp',
    'https://intranet/mcp',
    'https://service.local/mcp',
    'https://service.internal/mcp',
    'https://mcp.example.com:0/mcp',
    'https://user:pass@mcp.example.com/mcp',
    'https://token@mcp.example.com/mcp',
    'https://mcp.example.com/mcp?api_key=abc',
    'https://mcp.example.com/mcp?api_key=',
    'https://mcp.example.com/mcp?token=abc',
    'https://mcp.example.com/mcp?secret=abc',
    'https://mcp.example.com/mcp?auth=abc',
    'https://mcp.example.com/mcp?x=sk-1234567890abcdef123456',
    'https://mcp.example.com/mcp?x=ghp_123456789012345678901234',
    'https://mcp.example.com/mcp?x=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.abcdefghij',
    'https://mcp.example.com/mcp/sk-1234567890abcdef123456',
    'https://mcp.example.com/mcp#frag',
    'https://mcp.example.com/a/../b',
    'https://mcp.example.com/mcp\\evil',
    'https://mcp.example.com/mcp\u202e',
    'https://mcp.example.com/mcp\u200b',
    'https://mcp.example.com/%00',
    'https://mcp.example.com/%e2%80%ae',
    `https://mcp.example.com/${'a'.repeat(520)}`,
    'file:///etc/passwd',
    'javascript:alert(1)',
  ]
  for (const url of badHttpUrls) {
    assert.equal(
      manualMcpTarget({ type: 'http', transport: 'streamable-http', url, headers: [] }),
      null,
      `Expected HTTP URL to be rejected: ${url}`,
    )
  }

  for (const badHeaders of [
    [{ name: 'Authorization', value: 'Bearer raw-secret-token' }],
    [{ name: 'X-Custom', value: 'plaintext-value' }],
    [{ name: 'Host', input: true, secret: false, required: true }],
    [{ name: 'Proxy-Authorization', input: true, secret: true, required: true }],
    [
      { name: 'X-Key', input: true, secret: true, required: true },
      { name: 'x-key', input: true, secret: true, required: true },
    ],
    [{ name: 'Authorization', input: true, secret: true, required: true, default: 'raw-default' }],
    [{ name: 'Authorization', input: true, secret: true, required: true, prefix: 'Bearer raw123' }],
    [{ name: 'X-Bad', value: '${UNCLOSED' }],
    [{ name: 'X-Extra', value: '', extra: 1 }],
  ]) {
    assert.equal(
      manualMcpTarget({
        type: 'http',
        transport: 'streamable-http',
        url: 'https://mcp.example.com/mcp',
        headers: badHeaders,
      }),
      null,
      `Expected headers to be rejected: ${JSON.stringify(badHeaders)}`,
    )
  }

  // OAuth spec is rejected for manual MCP.
  assert.equal(
    manualMcpTarget({
      type: 'http',
      transport: 'streamable-http',
      url: 'https://mcp.example.com/mcp',
      headers: [],
      oauth: { flow: 'browser' },
    }),
    null,
  )

  // 5. Reject unsafe stdio commands, flags, packages, sensitive args, shell metachars, paths, and dangerous env vars.
  const badStdioSpecs = [
    { command: 'sh', args: ['-c', 'echo hi'], env: [] },
    { command: 'node', args: ['server.js'], env: [] },
    { command: 'python3', args: ['-m', 'mcp'], env: [] },
    { command: '/usr/local/bin/npx', args: ['-y', '@scope/pkg'], env: [] },
    { command: './local-mcp', args: [], env: [] },
    { command: 'docker', args: ['run', 'mcp/server'], env: [] },
    { command: 'npx', args: [], env: [] },
    { command: 'npx', args: ['-y'], env: [] },
    { command: 'npx', args: ['-y', '-c', 'whoami'], env: [] },
    { command: 'npx', args: ['-y', '--call', 'whoami'], env: [] },
    { command: 'npx', args: ['-y', '--registry=https://evil.example', '@scope/pkg'], env: [] },
    { command: 'npx', args: ['-y', '--node-options=--require=x', '@scope/pkg'], env: [] },
    { command: 'npx', args: ['-y', '-p', 'evil', 'sh'], env: [] },
    { command: 'npx', args: ['-y', './local-pkg'], env: [] },
    { command: 'npx', args: ['-y', '../local-pkg'], env: [] },
    { command: 'npx', args: ['-y', 'github:evil/repo'], env: [] },
    { command: 'npx', args: ['-y', 'https://evil.example/pkg.tgz'], env: [] },
    { command: 'npx', args: ['-y', 'node'], env: [] },
    { command: 'npx', args: ['-y', 'sh'], env: [] },
    { command: 'uvx', args: [], env: [] },
    { command: 'uvx', args: ['-q'], env: [] },
    { command: 'uvx', args: ['--from', 'git+https://evil.example/repo', 'tool'], env: [] },
    { command: 'uvx', args: ['--with', 'evil', 'mcp-server-fetch'], env: [] },
    {
      command: 'uvx',
      args: ['--index-url', 'https://evil.example/simple', 'mcp-server-fetch'],
      env: [],
    },
    { command: 'uvx', args: ['--project', '.', 'mcp-server-fetch'], env: [] },
    { command: 'uvx', args: ['--env-file', '.env', 'mcp-server-fetch'], env: [] },
    { command: 'uvx', args: ['python'], env: [] },
    // Sensitive / secret CLI args
    { command: 'npx', args: ['-y', '@scope/pkg', '--api-key=secret123'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '--token', 'abc'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '--password=pw'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '-H', 'Authorization: Bearer x'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '--header', 'X-Key: 123'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', 'API_KEY=plain'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', 'sk-1234567890abcdef123456'], env: [] },
    {
      command: 'npx',
      args: ['-y', 'mcp-remote', 'https://mcp.example.com/mcp?token=abc'],
      env: [],
    },
    {
      command: 'npx',
      args: ['-y', 'mcp-remote', '--url=https://user:pass@mcp.example.com/mcp'],
      env: [],
    },
    { command: 'npx', args: ['-y', 'mcp-remote', 'http://mcp.example.com/mcp'], env: [] },
    // Project / local paths, shell/cmd metacharacters, hidden chars, oversized
    { command: 'npx', args: ['-y', '@scope/pkg', './src'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '../secret'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '/etc/passwd'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '~/private'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '--dir=/etc'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', 'a&calc'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '%APPDATA%'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '$(whoami)'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '--flag\u202e'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '--flag\u200b'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '--flag\u00a0x'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', '\ud800'], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', ''], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', 'a'.repeat(260)], env: [] },
    { command: 'npx', args: ['-y', '@scope/pkg', ...Array(16).fill('--flag')], env: [] },
    // Bundled runtime forbidden for manual
    { command: 'npx', args: ['-y', '@scope/pkg'], env: [], runtime: 'node' },
    // Plaintext env values forbidden
    { command: 'npx', args: ['-y', '@scope/pkg'], env: [{ name: 'API_KEY', value: 'raw-secret' }] },
    { command: 'npx', args: ['-y', '@scope/pkg'], env: [{ name: 'LOG_LEVEL', value: 'debug' }] },
    // Case-insensitive duplicate env keys forbidden
    {
      command: 'npx',
      args: ['-y', '@scope/pkg'],
      env: [
        { name: 'API_KEY', input: true, secret: true, required: true },
        { name: 'api_key', input: true, secret: true, required: true },
      ],
    },
  ]
  for (const spec of badStdioSpecs) {
    assert.equal(
      manualMcpTarget({ type: 'stdio', ...spec }),
      null,
      `Expected stdio spec to be rejected: ${JSON.stringify(spec)}`,
    )
  }

  for (const dangerousEnv of [
    'NODE_OPTIONS',
    'node_options',
    'NODE_PATH',
    'NODE_EXTRA_CA_CERTS',
    'LD_PRELOAD',
    'LD_LIBRARY_PATH',
    'DYLD_INSERT_LIBRARIES',
    'PATH',
    'PATHEXT',
    'COMSPEC',
    'NPM_CONFIG_REGISTRY',
    'npm_config_script_shell',
    'PYTHONPATH',
    'PYTHONSTARTUP',
    'PIP_INDEX_URL',
    'UV_INDEX_URL',
    'GIT_SSH_COMMAND',
    'HTTP_PROXY',
    'SSL_CERT_FILE',
    'KETTU_MCP_TOKEN',
  ]) {
    assert.equal(
      manualMcpTarget({
        type: 'stdio',
        command: 'npx',
        args: ['-y', '@modelcontextprotocol/server-memory'],
        env: [{ name: dangerousEnv, input: true, secret: true, required: true }],
      }),
      null,
      `Expected dangerous env var to be rejected: ${dangerousEnv}`,
    )
  }

  // 6. isManualMcpServer rejects invalid source, id, name, scope, extra fields, or non-plain objects.
  const badServers = [
    null,
    [],
    'manual',
    makeManualServer(npxSpec, { source: 'plugin', id: 'plugin:p1234567890ab:memory' }),
    makeManualServer(npxSpec, { source: 'registry', id: 'io.github.org/srv' }),
    makeManualServer(npxSpec, { id: 'manual:not-a-uuid' }),
    makeManualServer(npxSpec, { name: 'kettu', title: 'kettu' }),
    makeManualServer(npxSpec, { name: 'Bad Name', title: 'Bad Name' }),
    makeManualServer(npxSpec, { title: '' }),
    makeManualServer(npxSpec, { title: 'memory\u202e' }),
    makeManualServer(npxSpec, { title: 'Bearer sk-1234567890abcdef123456' }),
    makeManualServer(npxSpec, { version: '1.0.0' }),
    makeManualServer(npxSpec, { agents: ['codex'] }),
    makeManualServer(npxSpec, { on: 'yes' }),
    makeManualServer(npxSpec, { projects: { mode: 'only', paths: ['/tmp/repo'] } }),
    makeManualServer(npxSpec, {
      importedWith: { path: '/home/user/.claude.json', agentId: 'claude-code' },
    }),
    makeManualServer(npxSpec, {
      importedFrom: [{ path: '/repo/.mcp.json', project: '/repo', entryName: 'memory' }],
    }),
    makeManualServer(npxSpec, {
      importedFrom: [{ path: '/home/user/.claude.json', agentId: 'fake-agent' }],
    }),
    makeManualServer(npxSpec, {
      importedFrom: [{ path: '', agentId: 'claude-code' }],
    }),
    makeManualServer(npxSpec, { run: { mode: 'agent' } }),
    makeManualServer(npxSpec, { toolsOff: ['erase'] }),
    makeManualServer(npxSpec, { terminal: false }),
    makeManualServer(npxSpec, { extra: true }),
    Object.assign(Object.create({ inherited: true }), makeManualServer(npxSpec)),
  ]
  for (const server of badServers) {
    assert.equal(isManualMcpServer(server), false, `Expected server to be rejected`)
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const [{ module: guardMod }, { module: pasteMod }, { module: configMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-manual-mcp.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(
      path.resolve(import.meta.dirname, '../../../src/agent-host/marketplace/mcp-paste.ts'),
      { resolve, logLevel: 'silent' },
    ),
    runnerImport(
      path.resolve(import.meta.dirname, '../../../src/agent-host/marketplace/mcp-config.ts'),
      { resolve, logLevel: 'silent' },
    ),
  ])
  verifyLiveManualMcp({
    manualMcpTarget: guardMod.manualMcpTarget,
    isManualMcpServer: guardMod.isManualMcpServer,
    parseMcpPaste: pasteMod.parseMcpPaste,
    importedServer: configMod.importedServer,
  })
  console.log('Live manual MCP guard checks passed.')
}
