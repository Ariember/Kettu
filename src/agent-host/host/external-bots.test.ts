import type { ChildProcess } from 'node:child_process'
import { EventEmitter } from 'node:events'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { PassThrough } from 'node:stream'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentId } from '@shared/agents'
import type { ExternalConnectState } from '@shared/external-bots'
import type { AgentManager } from '../agents'
import type { ExternalBots } from '../bots/external'
import type { AgentDefinition } from '../catalog'
import type { AgentConnection } from '../connection'
import type { HostedContext, HostedSpawn } from '../driver'
import { newExternalAgentId } from '../external/accounts'
import type { HostNetwork } from '../network'
import { HostExternalBots } from './external-bots'

let userDataPath: string

beforeEach(async () => {
  userDataPath = await mkdtemp(path.join(tmpdir(), 'oinas-external-'))
})

afterEach(async () => {
  await rm(userDataPath, { recursive: true, force: true, maxRetries: 3 })
})

function setup(spawn?: HostedSpawn) {
  const definitions = new Map<AgentId, AgentDefinition>()
  const connections = new Map<AgentId, AgentConnection>()
  const agents = {
    addExternalAgent: (id: AgentId, def: AgentDefinition) => definitions.set(id, def),
    removeExternalAgent: async (id: AgentId) => {
      connections.get(id)?.close()
      connections.delete(id)
      definitions.delete(id)
    },
    ensureReady: async (id: AgentId) => {
      const connection = definitions.get(id)!.external!.connect({ env: {}, spawn } as HostedContext)
      connections.set(id, connection)
    },
  } as unknown as AgentManager
  const receives = vi.fn(() => false)
  const create = vi.fn(async () => 'bot-1')
  const bots = { receives, create } as unknown as ExternalBots
  const events: ExternalConnectState[] = []
  const log = vi.fn()
  const host = new HostExternalBots({
    options: {
      platform: 'win32',
      userDataPath,
      appVersion: '1.0.0',
      baseEnv: {},
      fakeExternal: { mused: 'mused.exe' },
    },
    agents: () => agents,
    bots: () => bots,
    network: { route: () => ({}) } as unknown as HostNetwork,
    secrets: { loaded: () => true, get: () => null, set: async () => {} },
    removed: async () => {},
    connecting: (state) => events.push(state),
    log,
  })
  vi.spyOn(host.accounts, 'musedBrowser').mockResolvedValue(null)
  return { host, api: host.handlers(bots), receives, connections, create, events, log }
}

describe('external Bot worker lifetime', () => {
  it('stays awake while a cancelled dots sign-in finishes cleaning up', async () => {
    const { host, api } = setup()
    const check = Promise.withResolvers<boolean>()
    vi.spyOn(host.accounts, 'hasCodex').mockReturnValue(check.promise)
    expect(host.hasActiveWork()).toBe(false)
    const { connectId } = await api['bots.externalConnect']({ provider: 'dots' })
    expect(host.hasActiveWork()).toBe(true)
    await api['bots.externalConnectCancel']({ connectId })
    expect(host.hasActiveWork()).toBe(true)
    check.resolve(false)
    await vi.waitFor(() => expect(host.hasActiveWork()).toBe(false))
    expect(await api['bots.externalConnectState']({ connectId })).toEqual({
      connectId,
      phase: 'cancelled',
    })
  })

  it('keeps only a running account with receiving enabled awake after restart', async () => {
    const id = newExternalAgentId('muse')
    await setup().host.accounts.keep(id, { id: 'vm-1', name: null, email: null }, {})
    const { host, receives, connections } = setup()
    await host.accounts.load()
    receives.mockReturnValue(true)
    expect(host.hasActiveWork()).toBe(false)
    host.accounts.listen()
    expect(host.hasActiveWork()).toBe(true)
    receives.mockReturnValue(false)
    expect(host.hasActiveWork()).toBe(false)
    receives.mockReturnValue(true)
    const running = connections.get(id)!
    running.close()
    await running.closed
    expect(host.hasActiveWork()).toBe(false)
  })

  it.each([true, false])(
    'verifies Muse identity after exit 5 (signed in: %s)',
    async (signedIn) => {
      const login = new EventEmitter()
      const status = Promise.withResolvers<void>()
      const calls: string[] = []
      const spawn: HostedSpawn = ({ args }) => {
        if (args.includes('login')) return login as ChildProcess
        const stdin = new PassThrough()
        const stdout = new PassThrough()
        stdin.on('data', (chunk: Buffer) => {
          const { id, method, params } = JSON.parse(chunk.toString())
          if (method === 'initialize') stdout.write(JSON.stringify({ id, result: {} }) + '\n')
          if (method !== 'tools/call') return
          calls.push(params.name)
          void status.promise.then(() => {
            const structuredContent = signedIn
              ? { authenticated: true, vm_id: 'vm-1' }
              : { authenticated: false, auth_error: 'private error from Muse' }
            stdout.write(JSON.stringify({ id, result: { structuredContent } }) + '\n')
          })
        })
        return Object.assign(new EventEmitter(), { stdin, stdout }) as unknown as ChildProcess
      }
      const { host, api, create, events, log } = setup(spawn)
      const { connectId } = await api['bots.externalConnect']({ provider: 'muse' })
      await vi.waitFor(() => expect(events.at(-1)?.phase).toBe('waiting'))
      expect(host.hasActiveWork()).toBe(true)
      login.emit('close', 5)
      await vi.waitFor(() => expect(calls).toEqual(['muse_status']))
      expect(host.hasActiveWork()).toBe(true)
      expect(create).not.toHaveBeenCalled()
      status.resolve()
      await vi.waitFor(() => expect(host.hasActiveWork()).toBe(false))
      if (signedIn) {
        expect(events.at(-1)).toEqual({ connectId, phase: 'connected', botId: 'bot-1' })
        expect(host.accounts.find('muse', 'vm-1')).not.toBeNull()
      } else {
        expect(events.at(-1)).toMatchObject({ connectId, phase: 'failed', reason: 'signed_out' })
        expect(create).not.toHaveBeenCalled()
        expect(JSON.stringify([events, log.mock.calls])).not.toContain('private error from Muse')
      }
    },
  )
})
