import { EventEmitter } from 'node:events'
import { PassThrough } from 'node:stream'
import { describe, expect, it, vi } from 'vitest'
import { spawnIslandHelper } from './island/helper'
import { InProcessIslandPort, IslandHostPort, type IslandPort } from './island/host-port'

function createFakeChild() {
  const child = new EventEmitter() as EventEmitter & {
    stdin: PassThrough
    stdout: PassThrough
    stderr: PassThrough
    killedSignals: string[]
    kill: (signal?: string) => boolean
  }
  child.stdin = new PassThrough()
  child.stdout = new PassThrough()
  child.stderr = new PassThrough()
  child.killedSignals = []
  child.kill = (signal = 'SIGTERM') => {
    child.killedSignals.push(signal)
    return true
  }
  return child
}

describe('spawnIslandHelper', () => {
  it('returns null on non-macOS platforms without touching filesystem or spawning', async () => {
    const accessCheck = vi.fn(async () => {})
    const spawnProcess = vi.fn()
    const res = await spawnIslandHelper({
      platform: 'win32',
      resolveBinary: () => '/managed/kettu-island',
      accessCheck,
      spawnProcess: spawnProcess as never,
    })
    expect(res).toBeNull()
    expect(accessCheck).not.toHaveBeenCalled()
    expect(spawnProcess).not.toHaveBeenCalled()
  })

  it('returns null on macOS when uninstalled or not executable', async () => {
    const spawnProcess = vi.fn()
    expect(
      await spawnIslandHelper({
        platform: 'darwin',
        resolveBinary: () => null,
        spawnProcess: spawnProcess as never,
      }),
    ).toBeNull()

    expect(
      await spawnIslandHelper({
        platform: 'darwin',
        resolveBinary: () => '/managed/kettu-island',
        accessCheck: async () => {
          throw new Error('EACCES')
        },
        spawnProcess: spawnProcess as never,
      }),
    ).toBeNull()
    expect(spawnProcess).not.toHaveBeenCalled()
  })

  it('spawns with sanitized macOS env and bridges stdio/exit/kill cleanly', async () => {
    const prevSecret = process.env.OPENAI_API_KEY
    const prevDebug = process.env.KETTU_ISLAND_DEBUG
    process.env.OPENAI_API_KEY = 'sk-secret-must-not-leak'
    process.env.KETTU_ISLAND_DEBUG = '1'
    try {
      const fakeChild = createFakeChild()
      let capturedEnv: NodeJS.ProcessEnv | undefined
      const proc = await spawnIslandHelper({
        platform: 'darwin',
        resolveBinary: () => '/managed/sh.kettu.dynamic-island/1.0.0/kettu-island',
        allowDebugEnv: false,
        accessCheck: async () => {},
        spawnProcess: ((
          _cmd: string,
          _args: readonly string[],
          opts: { env?: NodeJS.ProcessEnv },
        ) => {
          capturedEnv = opts.env
          return fakeChild
        }) as never,
      })
      expect(proc).not.toBeNull()
      expect(capturedEnv?.OPENAI_API_KEY).toBeUndefined()
      expect(capturedEnv?.KETTU_ISLAND_DEBUG).toBeUndefined()

      const stdoutChunks: string[] = []
      const stderrChunks: string[] = []
      const exits: Array<[number | null, string | null]> = []
      proc!.onStdout((chunk) => stdoutChunks.push(Buffer.from(chunk).toString('utf8')))
      proc!.onStderr((text) => stderrChunks.push(text))
      proc!.onExit((code, signal) => exits.push([code, signal]))

      const written: string[] = []
      fakeChild.stdin.on('data', (buf: Buffer) => written.push(buf.toString('utf8')))
      proc!.write('{"type":"hello"}\n')
      fakeChild.stdout.write('{"type":"ready"}\n')
      fakeChild.stderr.write('warn: test\n')
      await new Promise((resolve) => setTimeout(resolve, 10))

      expect(written.join('')).toBe('{"type":"hello"}\n')
      expect(stdoutChunks.join('')).toBe('{"type":"ready"}\n')
      expect(stderrChunks.join('')).toBe('warn: test\n')

      proc!.kill()
      expect(fakeChild.killedSignals).toEqual(['SIGKILL'])

      // Duplicate exit/error notifications fire listeners only once.
      fakeChild.emit('exit', 0, null)
      fakeChild.emit('error', new Error('late'))
      expect(exits).toEqual([[0, null]])
    } finally {
      if (prevSecret === undefined) delete process.env.OPENAI_API_KEY
      else process.env.OPENAI_API_KEY = prevSecret
      if (prevDebug === undefined) delete process.env.KETTU_ISLAND_DEBUG
      else process.env.KETTU_ISLAND_DEBUG = prevDebug
    }
  })
})

describe('IslandHostPort and InProcessIslandPort', () => {
  it('enforces method allowlist and forwards events/responses on IslandHostPort', async () => {
    const emitter = new EventEmitter()
    const posted: unknown[] = []
    let closedPort = false
    const port: IslandPort = {
      postMessage: (msg) => posted.push(msg),
      on: (event, listener) => emitter.on(event, listener),
      start: () => {},
      close: () => {
        closedPort = true
      },
    }
    const events: unknown[] = []
    let onCloseCount = 0
    const client = new IslandHostPort(
      port,
      (ev) => events.push(ev),
      () => {
        onCloseCount += 1
      },
    )

    await expect(client.request('sessions.create' as never, {} as never)).rejects.toMatchObject({
      code: 'forbidden',
    })

    const reqPromise = client.request('sessions.list', { excludeArchived: true })
    expect(posted).toEqual([
      { type: 'request', id: 1, method: 'sessions.list', params: { excludeArchived: true } },
    ])
    emitter.emit('message', {
      data: { type: 'event', event: { type: 'session.removed', sessionId: 's1' } },
    })
    emitter.emit('message', { data: { type: 'response', id: 1, result: [] } })

    expect(await reqPromise).toEqual([])
    expect(events).toEqual([{ type: 'session.removed', sessionId: 's1' }])

    const pendingAfterClose = client.request('agents.list', undefined)
    client.close()
    expect(closedPort).toBe(true)
    expect(onCloseCount).toBe(1)
    await expect(pendingAfterClose).rejects.toMatchObject({ code: 'host_restarted' })
  })

  it('connects in-process AgentHost channel via InProcessIslandPort', async () => {
    const events: unknown[] = []
    let hostClosed = false
    let clientClosed = false
    const port = new InProcessIslandPort(
      (ev) => events.push(ev),
      () => {
        clientClosed = true
      },
    )

    port.onClose(() => {
      hostClosed = true
    })
    port.onMessage((msg) => {
      const req = msg as { id: number; method: string }
      if (req.method === 'agents.list') {
        port.send({ type: 'response', id: req.id, result: [] })
      }
    })

    await expect(port.request('settings.update' as never, {} as never)).rejects.toMatchObject({
      code: 'forbidden',
    })

    expect(await port.request('agents.list', undefined)).toEqual([])
    port.send({ type: 'event', event: { type: 'agent.removed', agentId: 'codex' } })
    expect(events).toEqual([{ type: 'agent.removed', agentId: 'codex' }])

    const pending = port.request('tasks.list', undefined)
    port.close()
    expect(hostClosed).toBe(true)
    expect(clientClosed).toBe(true)
    await expect(pending).rejects.toMatchObject({ code: 'host_restarted' })
  })
})
