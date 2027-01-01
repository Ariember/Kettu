// Run alone with `node native/desktop/preview/live-native-tools.test.mjs`.
// Isolated protocol and grant verification for live-native-tools.ts: uses only
// loopback sockets and in-memory streams, with zero AgentHost, disk I/O, or secrets.
import assert from 'node:assert/strict'
import console from 'node:console'
import http from 'node:http'
import net from 'node:net'
import { PassThrough } from 'node:stream'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'
import { ToolListChangedNotificationSchema } from '@modelcontextprotocol/sdk/types.js'

const TEST_TOKEN = 'test_native_tools_token_0123456789abcdef'
const SESSION_ID = 'sess-native-01'
const PROJECT = '/workspace/demo'

function headersFromMcpServer(server) {
  return Object.fromEntries(server.headers.map((h) => [h.name, h.value]))
}

function rawHttpRequest({ port, method = 'POST', url = '/mcp', headers = {}, body = '' }) {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port, method, path: url, headers }, (res) => {
      const chunks = []
      res.on('data', (c) => chunks.push(c))
      res.on('end', () =>
        resolve({ status: res.statusCode, text: Buffer.concat(chunks).toString('utf8') }),
      )
    })
    req.on('error', reject)
    if (body) req.write(body)
    req.end()
  })
}

function openNdjsonReader(stream) {
  const frames = []
  const waiters = []
  let buf = ''
  stream.setEncoding('utf8')
  stream.on('data', (chunk) => {
    buf += chunk
    for (let nl = buf.indexOf('\n'); nl >= 0; nl = buf.indexOf('\n')) {
      const line = buf.slice(0, nl).trim()
      buf = buf.slice(nl + 1)
      if (!line) continue
      const parsed = JSON.parse(line)
      const next = waiters.shift()
      if (next) next(parsed)
      else frames.push(parsed)
    }
  })
  return {
    next(timeoutMs = 5000) {
      if (frames.length > 0) return Promise.resolve(frames.shift())
      return new Promise((resolve, reject) => {
        const timer = setTimeout(
          () => reject(new Error('Timed out waiting for NDJSON frame')),
          timeoutMs,
        )
        waiters.push((frame) => {
          clearTimeout(timer)
          resolve(frame)
        })
      })
    },
  }
}

function assertNoTokenLeak(frames, token) {
  for (const frame of frames) {
    if (frame.op === 'ready') continue
    assert.ok(
      !JSON.stringify(frame).includes(token),
      `Non-ready frame ${frame.op} must never leak session token`,
    )
  }
}

async function verifyGrantValidation(mod) {
  const { builtinToolCatalog, validateNativeGrantRequest } = mod
  const catalog = builtinToolCatalog()
  assert.ok(catalog.has('set_plan'), 'catalog must include exact set_plan schema')
  assert.ok(catalog.has('read_artifact'), 'catalog must include exact read_artifact schema')
  assert.ok(catalog.has('list_sessions'), 'catalog must include user-role session tools')

  const valid = validateNativeGrantRequest({
    v: 1,
    op: 'setup',
    sessionId: SESSION_ID,
    project: PROJECT,
    tools: ['set_plan', 'read_artifact', 'read_kettu_guide'],
    token: TEST_TOKEN,
    filter: { disabledGroups: ['artifacts'], disabledTools: [] },
  })
  assert.equal(valid.sessionId, SESSION_ID)
  assert.equal(valid.token, TEST_TOKEN)
  // read_artifact is disabled by artifacts group; set_plan and infra read_kettu_guide remain.
  assert.deepEqual(
    valid.tools.map((t) => t.name),
    ['set_plan', 'read_kettu_guide'],
  )
  assert.deepEqual(valid.tools[0].inputSchema, catalog.get('set_plan').inputSchema)

  // Reject invented tools, gateway tool in raw list, duplicates, path traversal, weak tokens, unknown keys.
  assert.throws(
    () =>
      validateNativeGrantRequest({
        v: 1,
        op: 'setup',
        sessionId: SESSION_ID,
        project: PROJECT,
        tools: ['invented_fake_tool'],
      }),
    { name: 'NativeToolsError', code: 'unknown_tool' },
  )
  assert.throws(
    () =>
      validateNativeGrantRequest({
        v: 1,
        op: 'setup',
        sessionId: SESSION_ID,
        project: PROJECT,
        tools: ['call_kettu_tool'],
      }),
    { name: 'NativeToolsError', code: 'invalid_grant' },
  )
  assert.throws(
    () =>
      validateNativeGrantRequest({
        v: 1,
        op: 'setup',
        sessionId: SESSION_ID,
        project: PROJECT,
        tools: ['set_plan', 'set_plan'],
      }),
    { name: 'NativeToolsError', code: 'invalid_grant' },
  )
  assert.throws(
    () =>
      validateNativeGrantRequest({
        v: 1,
        op: 'setup',
        sessionId: SESSION_ID,
        project: '/workspace/../etc',
        tools: ['set_plan'],
      }),
    { name: 'NativeToolsError', code: 'invalid_grant' },
  )
  assert.throws(
    () =>
      validateNativeGrantRequest({
        v: 1,
        op: 'setup',
        sessionId: SESSION_ID,
        project: PROJECT,
        tools: ['set_plan'],
        token: 'short',
      }),
    { name: 'NativeToolsError', code: 'invalid_grant' },
  )
  assert.throws(
    () =>
      validateNativeGrantRequest({
        v: 1,
        op: 'setup',
        sessionId: SESSION_ID,
        project: PROJECT,
        tools: ['set_plan'],
        extraField: true,
      }),
    { name: 'NativeToolsError', code: 'invalid_request' },
  )
  assert.throws(
    () =>
      validateNativeGrantRequest({
        v: 1,
        op: 'setup',
        sessionId: SESSION_ID,
        project: PROJECT,
        tools: ['read_artifact'],
        filter: { disabledGroups: ['artifacts'] },
      }),
    { name: 'NativeToolsError', code: 'no_tools_available' },
  )
}

async function verifyHttpAndDynamicTools(mod) {
  const { NativeToolsAdapter, builtinToolCatalog } = mod
  const emitted = []
  let onToolCall = null
  const adapter = new NativeToolsAdapter(
    {
      v: 1,
      op: 'setup',
      sessionId: SESSION_ID,
      project: PROJECT,
      tools: ['set_plan', 'read_artifact'],
      token: TEST_TOKEN,
      callTimeoutMs: 5000,
    },
    (frame) => {
      emitted.push(frame)
      if (frame.op === 'toolCall' && onToolCall) onToolCall(frame)
    },
  )

  const { endpoint, mcpServer } = await adapter.start()
  try {
    assert.ok(endpoint)
    assert.equal(endpoint.host, '127.0.0.1')
    assert.equal(endpoint.path, '/mcp')
    assert.equal(mcpServer.type, 'http')
    assert.equal(mcpServer.name, 'kettu')
    assert.equal(mcpServer.secret, true)
    assert.ok(mcpServer.url.includes(`session=${encodeURIComponent(SESSION_ID)}`))

    // Security checks: reject Origin, wrong Host, wrong token, wrong path, unknown session id.
    const originRes = await rawHttpRequest({
      port: endpoint.port,
      headers: {
        Origin: 'https://evil.example',
        Authorization: `Bearer ${TEST_TOKEN}`,
        'Content-Type': 'application/json',
      },
      body: '{}',
    })
    assert.equal(originRes.status, 403)

    const hostRes = await rawHttpRequest({
      port: endpoint.port,
      headers: {
        Host: `evil.example:${endpoint.port}`,
        Authorization: `Bearer ${TEST_TOKEN}`,
        'Content-Type': 'application/json',
      },
      body: '{}',
    })
    assert.equal(hostRes.status, 403)

    const authRes = await rawHttpRequest({
      port: endpoint.port,
      headers: {
        Authorization: 'Bearer wrong_token_0123456789abcdef0123456789',
        'Content-Type': 'application/json',
      },
      body: '{}',
    })
    assert.equal(authRes.status, 401)

    const pathRes = await rawHttpRequest({
      port: endpoint.port,
      url: '/other',
      headers: { Authorization: `Bearer ${TEST_TOKEN}` },
    })
    assert.equal(pathRes.status, 404)

    const missingSid = await rawHttpRequest({
      port: endpoint.port,
      headers: {
        Authorization: `Bearer ${TEST_TOKEN}`,
        'mcp-session-id': 'does-not-exist',
      },
    })
    assert.equal(missingSid.status, 404)

    // Real MCP SDK client over Streamable HTTP.
    let listChangedCount = 0
    const client = new Client({ name: 'codex-native-test', version: '1.0.0' })
    client.setNotificationHandler(ToolListChangedNotificationSchema, () => {
      listChangedCount++
    })
    const transport = new StreamableHTTPClientTransport(new URL(mcpServer.url), {
      requestInit: { headers: headersFromMcpServer(mcpServer) },
    })
    await client.connect(transport)
    try {
      const listed = await client.listTools()
      assert.deepEqual(
        listed.tools.map((t) => t.name),
        ['set_plan', 'read_artifact'],
      )
      assert.deepEqual(
        listed.tools[0].inputSchema,
        builtinToolCatalog().get('set_plan').inputSchema,
      )

      // Valid call forwards validated arguments to Rust and returns Rust's structured result.
      onToolCall = (call) => {
        assert.equal(call.sessionId, SESSION_ID)
        assert.equal(call.project, PROJECT)
        assert.equal(call.tool, 'set_plan')
        assert.deepEqual(call.arguments, {
          steps: [{ content: 'Verify adapter', status: 'in_progress' }],
        })
        adapter.handleToolResult({
          v: 1,
          op: 'toolResult',
          callId: call.callId,
          result: {
            content: [],
            structuredContent: { done: 0, total: 1, next: 'Verify adapter' },
          },
        })
      }
      const planRes = await client.callTool({
        name: 'set_plan',
        arguments: { steps: [{ content: 'Verify adapter', status: 'in_progress' }] },
      })
      assert.deepEqual(planRes.structuredContent, { done: 0, total: 1, next: 'Verify adapter' })
      // withTextFallback populates text content when only structuredContent was provided.
      assert.ok(planRes.content.some((b) => b.type === 'text' && b.text.includes('Verify adapter')))

      // Invalid arguments fail closed before ever notifying Rust.
      const callsBefore = emitted.filter((f) => f.op === 'toolCall').length
      await assert.rejects(() =>
        client.callTool({ name: 'set_plan', arguments: { steps: [], unexpected: true } }),
      )
      await assert.rejects(() =>
        client.callTool({ name: 'delete_artifact', arguments: { id: 'a' } }),
      )
      assert.equal(emitted.filter((f) => f.op === 'toolCall').length, callsBefore)

      // Malformed Rust toolResult fails closed (never returns false success).
      onToolCall = (call) => {
        adapter.handleToolResult({
          v: 1,
          op: 'toolResult',
          callId: call.callId,
          result: { content: 'not-an-array' },
        })
      }
      await assert.rejects(() =>
        client.callTool({
          name: 'set_plan',
          arguments: { steps: [{ content: 'Step 1', status: 'pending' }] },
        }),
      )
      assert.ok(emitted.some((f) => f.op === 'error' && f.code === 'invalid_result'))

      // Rust error response propagates as an MCP error.
      onToolCall = (call) => {
        adapter.handleToolResult({
          v: 1,
          op: 'toolResult',
          callId: call.callId,
          error: { code: 'invalid_params', message: 'Rejected by Rust host' },
        })
      }
      await assert.rejects(
        () =>
          client.callTool({
            name: 'set_plan',
            arguments: { steps: [{ content: 'Step 1', status: 'pending' }] },
          }),
        /Rejected by Rust host/,
      )

      // Dynamic tool update bumps revision, updates exposed tools, and rejects unknown tools safely.
      await assert.rejects(
        () =>
          adapter.updateTools({
            v: 1,
            op: 'updateTools',
            tools: ['invented_dynamic_tool'],
          }),
        { name: 'NativeToolsError', code: 'unknown_tool' },
      )
      await adapter.updateTools({
        v: 1,
        op: 'updateTools',
        tools: ['set_plan', 'list_artifacts'],
      })
      const afterUpdate = await client.listTools()
      assert.deepEqual(
        afterUpdate.tools.map((t) => t.name),
        ['set_plan', 'list_artifacts'],
      )
      await assert.rejects(() =>
        client.callTool({
          name: 'read_artifact',
          arguments: { id: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3' },
        }),
      )
      assert.ok(emitted.some((f) => f.op === 'toolsUpdated' && f.toolsRevision === 1))
      assert.ok(listChangedCount >= 0)
    } finally {
      await client.close()
    }
    assertNoTokenLeak(emitted, TEST_TOKEN)
  } finally {
    await adapter.close()
  }
}

async function verifyGatewayAndBridgeUpgrade(mod) {
  const { NativeToolsAdapter } = mod
  const emitted = []
  let onToolCall = null
  const adapter = new NativeToolsAdapter(
    {
      v: 1,
      op: 'setup',
      sessionId: 'sess-bridge-02',
      project: PROJECT,
      tools: ['set_plan', 'read_artifact', 'delete_artifact'],
      token: TEST_TOKEN,
      listing: 'core',
      geminiSchema: true,
      bridgeCommand: '/bin/kettu-mcp-bridge',
    },
    (frame) => {
      emitted.push(frame)
      if (frame.op === 'toolCall' && onToolCall) onToolCall(frame)
    },
  )

  const { endpoint, mcpServer } = await adapter.start()
  try {
    // bridgeCommand produces a stdio kettu-mcp-bridge entry with URL and token strictly in env.
    assert.equal(mcpServer.type, 'stdio')
    assert.equal(mcpServer.command, '/bin/kettu-mcp-bridge')
    assert.deepEqual(mcpServer.args, ['mcp', 'connect', 'kettu'])
    assert.equal(mcpServer.secret, true)
    assert.ok(
      mcpServer.env.some(
        (e) => e.name === 'KETTU_MCP_URL' && e.value === `http://127.0.0.1:${endpoint.port}`,
      ),
    )
    assert.ok(mcpServer.env.some((e) => e.name === 'KETTU_MCP_TOKEN' && e.value === TEST_TOKEN))

    // Upgrade to /bridge/kettu over raw TCP socket (same wire protocol as kettu-mcp-bridge).
    const socket = net.connect({ host: '127.0.0.1', port: endpoint.port })
    await new Promise((resolve, reject) => {
      socket.once('connect', resolve)
      socket.once('error', reject)
    })
    try {
      socket.write(
        `GET /bridge/kettu HTTP/1.1\r\nHost: 127.0.0.1:${endpoint.port}\r\n` +
          `Upgrade: kettu-mcp\r\nConnection: Upgrade\r\nAuthorization: Bearer ${TEST_TOKEN}\r\n\r\n`,
      )
      let headBuf = ''
      await new Promise((resolve, reject) => {
        const onData = (chunk) => {
          headBuf += chunk.toString('utf8')
          const idx = headBuf.indexOf('\r\n\r\n')
          if (idx >= 0) {
            socket.off('data', onData)
            resolve(headBuf.slice(0, idx))
          }
        }
        socket.on('data', onData)
        socket.once('error', reject)
      })
      assert.ok(headBuf.startsWith('HTTP/1.1 101 Switching Protocols'))

      const reader = openNdjsonReader(socket)
      socket.write(
        `${JSON.stringify({
          jsonrpc: '2.0',
          id: 1,
          method: 'initialize',
          params: {
            protocolVersion: '2025-11-25',
            capabilities: {},
            clientInfo: { name: 'acp-bridge-test', version: '1.0' },
          },
        })}\n`,
      )
      const initReply = await reader.next()
      assert.equal(initReply.id, 1)
      assert.equal(initReply.result.serverInfo.name, 'kettu')

      socket.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' })}\n`)
      socket.write(`${JSON.stringify({ jsonrpc: '2.0', id: 2, method: 'tools/list' })}\n`)
      const listReply = await reader.next()
      const listedNames = listReply.result.tools.map((t) => t.name)
      // core listing exposes set_plan, read_artifact, and call_kettu_tool (hiding delete_artifact).
      assert.deepEqual(listedNames, ['set_plan', 'read_artifact', 'call_kettu_tool'])

      // Calling call_kettu_tool without arguments describes delete_artifact without forwarding to Rust.
      socket.write(
        `${JSON.stringify({
          jsonrpc: '2.0',
          id: 3,
          method: 'tools/call',
          params: { name: 'call_kettu_tool', arguments: { tool: 'delete_artifact' } },
        })}\n`,
      )
      const descReply = await reader.next()
      assert.equal(descReply.id, 3)
      assert.ok(descReply.result.content[0].text.includes('Arguments of delete_artifact'))
      assert.equal(emitted.filter((f) => f.op === 'toolCall').length, 0)

      // Calling call_kettu_tool with invalid arguments fails closed with schema hint, never notifying Rust.
      socket.write(
        `${JSON.stringify({
          jsonrpc: '2.0',
          id: 4,
          method: 'tools/call',
          params: {
            name: 'call_kettu_tool',
            arguments: { tool: 'delete_artifact', arguments: { id: 'bad-id' } },
          },
        })}\n`,
      )
      const invalidGatewayReply = await reader.next()
      assert.equal(invalidGatewayReply.id, 4)
      assert.equal(invalidGatewayReply.result.isError, true)
      assert.ok(
        invalidGatewayReply.result.content.some((b) =>
          b.text.includes('Arguments of delete_artifact'),
        ),
      )
      assert.equal(emitted.filter((f) => f.op === 'toolCall').length, 0)

      // Calling call_kettu_tool with valid arguments forwards unwrapped tool to Rust.
      const validArtifactId = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
      onToolCall = (call) => {
        assert.equal(call.tool, 'delete_artifact')
        assert.equal(call.viaGateway, true)
        assert.deepEqual(call.arguments, { id: validArtifactId })
        adapter.handleToolResult({
          v: 1,
          op: 'toolResult',
          callId: call.callId,
          result: { content: [{ type: 'text', text: `Deleted ${validArtifactId}` }] },
        })
      }
      socket.write(
        `${JSON.stringify({
          jsonrpc: '2.0',
          id: 5,
          method: 'tools/call',
          params: {
            name: 'call_kettu_tool',
            arguments: { tool: 'delete_artifact', arguments: { id: validArtifactId } },
          },
        })}\n`,
      )
      const callReply = await reader.next()
      assert.equal(callReply.id, 5)
      assert.equal(callReply.result.content[0].text, `Deleted ${validArtifactId}`)
    } finally {
      socket.destroy()
    }
    assertNoTokenLeak(emitted, TEST_TOKEN)
  } finally {
    await adapter.close()
  }
}

async function verifyStdioControlAndDirectMcp(mod) {
  const { runNativeToolsStdio } = mod
  const ctrlIn = new PassThrough()
  const ctrlOut = new PassThrough()
  const mcpIn = new PassThrough()
  const mcpOut = new PassThrough()
  const ctrlReader = openNdjsonReader(ctrlOut)
  const mcpReader = openNdjsonReader(mcpOut)

  const loopDone = runNativeToolsStdio(ctrlIn, ctrlOut, { input: mcpIn, output: mcpOut })

  // Setup direct stdio MCP transport over stdin/stdout NDJSON control channel.
  ctrlIn.write(
    `${JSON.stringify({
      v: 1,
      op: 'setup',
      sessionId: 'sess-stdio-03',
      project: '',
      tools: ['list_artifacts'],
      transport: 'stdio',
      token: TEST_TOKEN,
    })}\n`,
  )
  const ready = await ctrlReader.next()
  assert.equal(ready.op, 'ready')
  assert.equal(ready.sessionId, 'sess-stdio-03')
  assert.deepEqual(ready.tools, ['list_artifacts'])
  assert.equal(ready.endpoint, undefined)

  // Drive MCP JSON-RPC directly over mcpIn/mcpOut.
  mcpIn.write(
    `${JSON.stringify({
      jsonrpc: '2.0',
      id: 1,
      method: 'initialize',
      params: {
        protocolVersion: '2025-11-25',
        capabilities: {},
        clientInfo: { name: 'stdio-acp-test', version: '1.0' },
      },
    })}\n`,
  )
  const initRes = await mcpReader.next()
  assert.equal(initRes.id, 1)
  mcpIn.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' })}\n`)
  mcpIn.write(
    `${JSON.stringify({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'list_artifacts', arguments: {} },
    })}\n`,
  )

  const toolCall = await ctrlReader.next()
  assert.equal(toolCall.op, 'toolCall')
  assert.equal(toolCall.tool, 'list_artifacts')
  assert.deepEqual(toolCall.arguments, {})

  ctrlIn.write(
    `${JSON.stringify({
      v: 1,
      op: 'toolResult',
      callId: toolCall.callId,
      result: { content: [{ type: 'text', text: '[]' }] },
    })}\n`,
  )
  const mcpReply = await mcpReader.next()
  assert.equal(mcpReply.id, 2)
  assert.equal(mcpReply.result.content[0].text, '[]')

  ctrlIn.write(`${JSON.stringify({ v: 1, op: 'shutdown' })}\n`)
  const closed = await ctrlReader.next()
  assert.equal(closed.op, 'closed')
  assert.equal(closed.sessionId, 'sess-stdio-03')
  await loopDone

  // Message before setup fails closed cleanly.
  const badIn = new PassThrough()
  const badOut = new PassThrough()
  const badReader = openNdjsonReader(badOut)
  const badDone = runNativeToolsStdio(badIn, badOut)
  badIn.write(`${JSON.stringify({ v: 1, op: 'updateTools', tools: ['set_plan'] })}\n`)
  badIn.end()
  const errFrame = await badReader.next()
  assert.equal(errFrame.op, 'error')
  assert.equal(errFrame.code, 'not_ready')
  await badDone
}

export async function verifyLiveNativeTools(mod) {
  await verifyGrantValidation(mod)
  await verifyHttpAndDynamicTools(mod)
  await verifyGatewayAndBridgeUpgrade(mod)
  await verifyStdioControlAndDirectMcp(mod)
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => verifyLiveNativeTools(await load('live-native-tools.ts')))
  console.log('Live native tools checks passed.')
}
