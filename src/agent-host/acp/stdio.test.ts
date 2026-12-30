// Focused integration tests for the Rust-backed ACP process NDJSON stdio transport.

import { PassThrough, Readable, Writable } from 'node:stream'
import { MessageTooLargeError, type AnyMessage } from '@agentclientprotocol/sdk/unstable'
import { applyPatches, threadEntries, threadFromSnapshot, type ThreadState } from '@shared/thread'
import { afterEach, describe, expect, it } from 'vitest'
import type { AgentConnection, ConnectionHooks, SessionTarget } from '../connection'
import { newTurnScope } from '../session-updates'
import { AcpConnection, processTransport } from './connection'
import { acpStdioStream } from './stdio'

const connections: AgentConnection[] = []

afterEach(() => {
  for (const connection of connections.splice(0)) connection.close()
})

function hooks(): ConnectionHooks {
  return {
    traffic: () => {},
    account: () => {},
    ignored: () => {},
    log: () => {},
  }
}

function makeTarget(): { target: SessionTarget; thread: () => ThreadState } {
  let thread: ThreadState = threadFromSnapshot({
    session: {
      id: 'kettu-stdio-1',
      agentId: 'codex',
      projectPath: '/repo',
      acpSessionId: 's-1',
      status: 'ready',
      title: null,
      config: [],
      commands: [],
      usage: null,
      error: null,
      turnStartedAt: null,
      turnStartUsed: null,
      createdAt: 0,
      updatedAt: 0,
      parentId: null,
      origin: 'user',
      subagent: null,
      routine: null,
      queue: [],
      queuePaused: false,
    },
    entries: [],
    seq: 0,
  })
  let seq = 0
  const scope = newTurnScope()
  const target: SessionTarget = {
    context: () => ({
      thread,
      replaying: false,
      cancelling: false,
      scope,
      now: 1_000,
      nextId: () => `e:${++seq}`,
      sessionIdFor: (id) => id,
    }),
    apply: (output) => {
      thread = applyPatches(thread, output.patches)
    },
    requestPermission: async () => 'cancelled',
    send: () => {},
    startMode: () => null,
  }
  return { target, thread: () => thread }
}

function collectWrittenLines(stdin: PassThrough): unknown[] {
  const parsed: unknown[] = []
  let buffer = ''
  stdin.on('data', (chunk: Buffer) => {
    buffer += chunk.toString('utf8')
    for (let nl = buffer.indexOf('\n'); nl >= 0; nl = buffer.indexOf('\n')) {
      const line = buffer.slice(0, nl).trim()
      buffer = buffer.slice(nl + 1)
      if (line) parsed.push(JSON.parse(line))
    }
  })
  return parsed
}

async function readAll(stream: ReadableStream<AnyMessage>): Promise<AnyMessage[]> {
  const reader = stream.getReader()
  const items: AnyMessage[] = []
  try {
    for (;;) {
      const { value, done } = await reader.read()
      if (done) break
      items.push(value)
    }
  } finally {
    reader.releaseLock()
  }
  return items
}

describe('acpStdioStream and processTransport', () => {
  it('runs high-level AcpConnection sessions over processTransport with split UTF-8 and CRLF', async () => {
    const stdin = new PassThrough()
    const stdout = new PassThrough()
    const greeting = 'Hello \u4f60\u597d \ud83d\ude80'

    let inbound = ''
    stdin.on('data', (chunk: Buffer) => {
      inbound += chunk.toString('utf8')
      for (let nl = inbound.indexOf('\n'); nl >= 0; nl = inbound.indexOf('\n')) {
        const line = inbound.slice(0, nl).trim()
        inbound = inbound.slice(nl + 1)
        if (!line) continue
        const msg = JSON.parse(line) as { id?: number | string; method?: string }
        if (msg.method === 'initialize') {
          stdout.write(
            `${JSON.stringify({
              jsonrpc: '2.0',
              id: msg.id,
              result: { protocolVersion: 1, agentCapabilities: {}, authMethods: [] },
            })}\r\n`,
          )
        } else if (msg.method === 'session/new') {
          stdout.write(
            `${JSON.stringify({
              jsonrpc: '2.0',
              id: msg.id,
              result: { sessionId: 's-1' },
            })}\n`,
          )
        } else if (msg.method === 'session/prompt') {
          const updateLine = Buffer.from(
            `${JSON.stringify({
              jsonrpc: '2.0',
              method: 'session/update',
              params: {
                sessionId: 's-1',
                update: {
                  sessionUpdate: 'agent_message_chunk',
                  content: { type: 'text', text: greeting },
                },
              },
            })}\r\n`,
            'utf8',
          )
          // Split inside a multi-byte UTF-8 character and between CR and LF.
          const utf8Idx = updateLine.indexOf(Buffer.from('\u4f60', 'utf8'))
          stdout.write(updateLine.subarray(0, utf8Idx + 1))
          stdout.write(updateLine.subarray(utf8Idx + 1, updateLine.length - 1))
          stdout.write(updateLine.subarray(updateLine.length - 1))
          stdout.write(
            `${JSON.stringify({
              jsonrpc: '2.0',
              id: msg.id,
              result: { stopReason: 'end_turn' },
            })}\n`,
          )
        }
      }
    })

    const transport = processTransport(stdin, stdout)
    const connection = AcpConnection.connect(transport, hooks())
    connections.push(connection)

    const init = await connection.initialize('1.0.0')
    expect(init.capabilities).toBeDefined()

    const opened = await connection.newSession('/repo', { mcpServers: [] })
    expect(opened.sessionId).toBe('s-1')

    const { target, thread } = makeTarget()
    connection.register(opened.sessionId, target)

    const promptResult = await connection.prompt(opened.sessionId, [{ type: 'text', text: 'hi' }])
    expect(promptResult.stopReason).toBe('end_turn')
    expect(
      threadEntries(thread()).some(
        (entry) => entry.kind === 'agent' && entry.markdown === greeting,
      ),
    ).toBe(true)

    connection.close()
    // Ownership of process stdio stays with the launcher, not processTransport.close().
    expect(stdin.destroyed).toBe(false)
    expect(stdin.writableEnded).toBe(false)
    expect(stdout.destroyed).toBe(false)
  })

  it('decodes split UTF-8, split CRLF, empty/whitespace lines, and unterminated trailing EOF lines', async () => {
    const stdin = new PassThrough()
    const stdout = new PassThrough()
    const stream = acpStdioStream(stdin, stdout)

    const first = Buffer.from(
      `${JSON.stringify({ jsonrpc: '2.0', method: 'one', params: { text: '\u4e2d\u6587\ud83c\udf89' } })}\r\n`,
      'utf8',
    )
    const second = Buffer.from(
      `\n\r\n   \t  \n${JSON.stringify({ jsonrpc: '2.0', method: 'two', params: { ok: true } })}`,
      'utf8',
    )
    const splitAt = first.indexOf(Buffer.from('\ud83c\udf89', 'utf8')) + 2

    stdout.write(first.subarray(0, splitAt))
    stdout.write(first.subarray(splitAt, first.length - 1))
    stdout.write(first.subarray(first.length - 1))
    stdout.write(second)
    stdout.end()

    const messages = await readAll(stream.readable)
    expect(messages).toEqual([
      { jsonrpc: '2.0', method: 'one', params: { text: '\u4e2d\u6587\ud83c\udf89' } },
      { jsonrpc: '2.0', method: 'two', params: { ok: true } },
    ])
  })

  it('replies with protocol errors for malformed JSON, batches, and primitives while preserving order', async () => {
    const stdin = new PassThrough()
    const stdout = new PassThrough()
    const replies = collectWrittenLines(stdin)
    const stream = acpStdioStream(stdin, stdout)

    stdout.write(
      [
        JSON.stringify({ jsonrpc: '2.0', method: 'first' }),
        '{not valid json',
        JSON.stringify([{ jsonrpc: '2.0', id: 1, method: 'batched' }]),
        '42',
        'null',
        JSON.stringify({ jsonrpc: '2.0', method: 'second' }),
        '{trailing-malformed',
      ].join('\n'),
    )
    stdout.end()

    const messages = await readAll(stream.readable)
    expect(messages).toEqual([
      { jsonrpc: '2.0', method: 'first' },
      { jsonrpc: '2.0', method: 'second' },
    ])
    expect(replies).toEqual([
      { jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } },
      {
        jsonrpc: '2.0',
        id: null,
        error: { code: -32600, message: 'Invalid request: JSON-RPC batches are not supported' },
      },
      { jsonrpc: '2.0', id: null, error: { code: -32600, message: 'Invalid request', data: 42 } },
      { jsonrpc: '2.0', id: null, error: { code: -32600, message: 'Invalid request', data: null } },
      { jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } },
    ])
  })

  it('validates maxMessageBytes and delivers valid messages queued before an oversize line', async () => {
    const stdin = new PassThrough()
    const stdout = new PassThrough()

    for (const invalid of [0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(() => acpStdioStream(stdin, stdout, { maxMessageBytes: invalid })).toThrow(RangeError)
    }

    const limit = 64
    const stream = acpStdioStream(stdin, stdout, { maxMessageBytes: limit })
    const valid = { jsonrpc: '2.0', method: 'ok' } as const
    const oversize = `${JSON.stringify({ jsonrpc: '2.0', method: 'big', params: 'x'.repeat(limit) })}\n`

    stdout.write(`${JSON.stringify(valid)}\n${oversize}`)
    const reader = stream.readable.getReader()
    try {
      expect(await reader.read()).toEqual({ value: valid, done: false })
      const err = await reader.read().catch((caught: unknown) => caught)
      expect(err).toBeInstanceOf(MessageTooLargeError)
      expect((err as MessageTooLargeError).maxMessageBytes).toBe(limit)
    } finally {
      reader.releaseLock()
    }

    // Oversize split across chunks fails immediately without waiting for a newline.
    const stdin2 = new PassThrough()
    const stdout2 = new PassThrough()
    const stream2 = acpStdioStream(stdin2, stdout2, { maxMessageBytes: 32 })
    stdout2.write('{"jsonrpc":"2.0","method":"')
    stdout2.write('a'.repeat(40))
    const reader2 = stream2.readable.getReader()
    try {
      const err = await reader2.read().catch((caught: unknown) => caught)
      expect(err).toBeInstanceOf(MessageTooLargeError)
      expect((err as MessageTooLargeError).maxMessageBytes).toBe(32)
    } finally {
      reader2.releaseLock()
    }
  })

  it('delivers already-decoded messages before surfacing a stdout transport error', async () => {
    const stdin = new PassThrough()
    const stdout = new PassThrough()
    const stream = acpStdioStream(stdin, stdout)
    const m1: AnyMessage = { jsonrpc: '2.0', method: 'before-1' }
    const m2: AnyMessage = { jsonrpc: '2.0', method: 'before-2' }

    stdout.write(`${JSON.stringify(m1)}\n${JSON.stringify(m2)}\n`)
    stdout.destroy(new Error('stdout-boom'))

    const reader = stream.readable.getReader()
    try {
      expect(await reader.read()).toEqual({ value: m1, done: false })
      expect(await reader.read()).toEqual({ value: m2, done: false })
      await expect(reader.read()).rejects.toThrow('stdout-boom')
    } finally {
      reader.releaseLock()
    }
  })

  it('enforces readable backpressure on stdout and writable backpressure plus order on stdin', async () => {
    // 1. Readable backpressure: producer stays paused until the reader consumes messages.
    let produced = 0
    const total = 20
    const slowStdout = new Readable({
      highWaterMark: 64,
      read() {
        if (produced >= total) {
          this.push(null)
          return
        }
        const id = produced++
        this.push(`${JSON.stringify({ jsonrpc: '2.0', method: 'seq', params: { id } })}\n`)
      },
    })
    const stdin = new PassThrough()
    const stream = acpStdioStream(stdin, slowStdout)

    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(produced).toBeLessThan(total)

    const received = await readAll(stream.readable)
    expect(received.map((m) => ('params' in m ? (m.params as { id: number }).id : -1))).toEqual(
      Array.from({ length: total }, (_, i) => i),
    )

    // 2. Writable backpressure & strict FIFO ordering on slow stdin.
    const written: unknown[] = []
    const releaseQueue: (() => void)[] = []
    const slowStdin = new Writable({
      highWaterMark: 16,
      write(chunk: Buffer, _encoding, callback) {
        written.push(JSON.parse(chunk.toString('utf8')))
        releaseQueue.push(callback)
      },
    })
    const stdout = new PassThrough()
    const backpressured = acpStdioStream(slowStdin, stdout)
    const writer = backpressured.writable.getWriter()

    let firstSettled = false
    let secondSettled = false
    const p1 = writer
      .write({ jsonrpc: '2.0', method: 'out-1', params: { pad: 'x'.repeat(32) } })
      .then(() => {
        firstSettled = true
      })
    const p2 = writer
      .write({ jsonrpc: '2.0', method: 'out-2', params: { pad: 'y'.repeat(32) } })
      .then(() => {
        secondSettled = true
      })

    await new Promise((resolve) => setTimeout(resolve, 15))
    expect(firstSettled).toBe(false)
    expect(secondSettled).toBe(false)
    expect(written).toHaveLength(1)

    releaseQueue.shift()!()
    await p1
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(firstSettled).toBe(true)
    expect(secondSettled).toBe(false)
    expect(written).toHaveLength(2)

    releaseQueue.shift()!()
    await p2
    expect(secondSettled).toBe(true)
    expect(written.map((m) => (m as { method: string }).method)).toEqual(['out-1', 'out-2'])

    writer.releaseLock()
    await backpressured.readable.cancel()
  })

  it('detaches on cancel without closing stdio and propagates stdin failures', async () => {
    const stdin = new PassThrough()
    const stdout = new PassThrough()
    const transport = processTransport(stdin, stdout)

    const reader = transport.stream.readable.getReader()
    await reader.cancel('done')
    reader.releaseLock()
    transport.close()

    expect(stdout.listenerCount('data')).toBe(0)
    expect(stdout.destroyed).toBe(false)
    expect(stdin.destroyed).toBe(false)
    expect(stdin.writableEnded).toBe(false)

    // Destroying stdin fails both writable sends and malformed-line protocol error replies.
    const brokenStdin = new PassThrough()
    const liveStdout = new PassThrough()
    const stream = acpStdioStream(brokenStdin, liveStdout)
    brokenStdin.destroy(new Error('broken-pipe'))

    const writer = stream.writable.getWriter()
    await expect(writer.write({ jsonrpc: '2.0', method: 'ping' })).rejects.toThrow('broken-pipe')
    writer.releaseLock()

    liveStdout.write('{malformed\n')
    const brokenReader = stream.readable.getReader()
    await expect(brokenReader.read()).rejects.toThrow('broken-pipe')
    brokenReader.releaseLock()
  })
})
