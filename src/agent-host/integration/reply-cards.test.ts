// Real AgentHost session integration tests for `general.replyCards` prompt injection.

import { afterEach, describe, expect, it, vi } from 'vitest'
import { DEFAULT_SETTINGS, type HostSettings, type ReplyCardMode } from '@shared/settings'
import { hostSettings } from '../../host-services/settings-schema'
import { NATIVE_REPLY_CARD_KINDS, replyCardsPrompt } from '../guide/reply-cards'
import { FakeAppServer, threadResponse, turn } from '../testing/fake-app-server'
import { startTestHost, type TestHost } from '../testing/harness'

vi.setConfig({ testTimeout: 60_000 })

const hosts: TestHost[] = []

afterEach(async () => {
  for (const host of hosts.splice(0)) await host.stop()
})

function testHostSettings(replyCards?: ReplyCardMode): HostSettings {
  const base = hostSettings(structuredClone(DEFAULT_SETTINGS), 'en')
  return {
    ...base,
    agents: { codex: { enabled: true }, 'fake-agent': { enabled: true } },
    checkAgentUpdates: false,
    downloadService: false,
    ...(replyCards !== undefined ? { replyCards } : {}),
  }
}

describe('replyCards guide injection in real AgentHost sessions', () => {
  it('injects the 19-card guide in auto/ask modes, drops prepared sessions on change, and omits it when off', async () => {
    const instructions: string[] = []
    const unsubscribed: string[] = []
    let nextThread = 0

    const server = new FakeAppServer()
    server.on('thread/start', (params) => {
      nextThread += 1
      instructions.push(String(params.developerInstructions ?? ''))
      return threadResponse(`thread-${nextThread}`, {
        cwd: String(params.cwd ?? '/project'),
      })
    })
    server.on('thread/unsubscribe', (params) => {
      unsubscribed.push(String(params.threadId ?? ''))
      return { status: 'unsubscribed' }
    })
    server.on('turn/start', (_params, self) => ({ turn: turn(self.nextTurnId()) }))

    const host = await startTestHost({
      fakeAppServer: server,
      settings: testHostSettings('auto'),
    })
    hosts.push(host)
    const window = host.connect()
    await window.request('projects.add', { path: host.project })

    // 1. Default `'auto'` mode injects all 19 native cards (including `table`) without `app` or `market`.
    await window.request('sessions.create', {
      projectPath: host.project,
      agentId: 'codex',
    })
    expect(instructions).toHaveLength(1)
    const autoInstructions = instructions[0]!
    expect(autoInstructions).toContain(replyCardsPrompt('auto'))
    for (const kind of NATIVE_REPLY_CARD_KINDS) {
      expect(autoInstructions).toContain(`ui ${kind}`)
    }
    expect(autoInstructions).not.toMatch(/\bui\s+app\b/i)

    // 2. Preparing a session while `'auto'`, then switching to `'ask'`, drops the stale prepared
    //    session so the next new session starts with `'ask'` guidance.
    const prepared = await window.request('sessions.prepare', {
      projectPath: host.project,
      agentId: 'codex',
    })
    expect(prepared.id).toBeTruthy()
    expect(instructions).toHaveLength(2)

    await host.host.updateSettings(testHostSettings('ask'))
    await window.until(() => unsubscribed.includes('thread-2'))

    await window.request('sessions.create', {
      projectPath: host.project,
      agentId: 'codex',
    })
    expect(instructions).toHaveLength(3)
    expect(instructions[2]).toContain(replyCardsPrompt('ask'))
    expect(instructions[2]).not.toContain('without being asked')

    // 3. Switching to `'off'` stops injecting the reply cards guide into new sessions.
    await host.host.updateSettings(testHostSettings('off'))
    await window.request('sessions.create', {
      projectPath: host.project,
      agentId: 'codex',
    })
    expect(instructions).toHaveLength(4)
    expect(instructions[3]).not.toContain('ui table')
    expect(instructions[3]).not.toContain('ui chart')
  })
})
