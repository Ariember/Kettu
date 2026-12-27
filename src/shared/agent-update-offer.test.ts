import { describe, expect, it } from 'vitest'
import type { AgentStatus } from './agent-host'
import { skippedAgentVersion, updateAgents, updateOffer } from './agent-update-offer'
import { harnessOf, type AgentId } from './agents'

function makeAgent(id: AgentId, overrides: Partial<AgentStatus> = {}): AgentStatus {
  const harnessId = harnessOf(id)
  return {
    id,
    name: id,
    harnessId,
    harnessName: harnessId,
    isDefault: id === harnessId,
    registered: true,
    disabled: false,
    hidden: false,
    apiKey: null,
    state: 'ready',
    version: '1.0.0',
    package: null,
    signIn: 'signed-in',
    authMethods: [],
    canLogout: false,
    account: null,
    limits: [],
    detail: null,
    installUrl: null,
    progress: [],
    launchCommand: harnessId,
    binaryOverride: null,
    binaryCommand: null,
    update: null,
    updateCheckedAt: null,
    updateSkipped: false,
    task: null,
    installMethods: [],
    cli: null,
    configDir: null,
    kettuServer: { runs: true, active: true },
    capabilities: {
      loadSession: true,
      listSessions: true,
      resumeSession: true,
      closeSession: true,
      deleteSession: true,
      forkSession: false,
      forkAtMessage: false,
      steering: false,
      reports: true,
      context: false,
      liveContext: false,
      account: true,
      mcpHttp: null,
      prompt: null,
    },
    ...overrides,
  }
}

describe('updateAgents (#10057, #10128)', () => {
  const codex = (id: AgentId, overrides: Partial<AgentStatus> = {}) =>
    makeAgent(id, {
      harnessName: 'Codex',
      cli: {
        command: 'codex',
        installed: { path: '/usr/bin/codex', version: '0.30.0', variable: null, problem: null },
        method: 'npm',
        update: { version: '0.31.0', command: 'npm install -g @openai/codex@latest' },
      },
      ...overrides,
    })
  const unregistered = { registered: false }
  const ids = (statuses: AgentStatus[]) => updateAgents(statuses).map((s) => s.id)

  it('lists each program once, through the default agent or else the first that is on', () => {
    expect(ids([codex('codex', unregistered), codex('codex~1')])).toEqual(['codex~1'])
    expect(ids([codex('codex', { disabled: true }), codex('codex~1')])).toEqual(['codex~1'])
    expect(ids([codex('codex~1'), codex('codex')])).toEqual(['codex'])
    expect(ids([codex('codex~1', { disabled: true }), codex('codex~2'), codex('codex~3')])).toEqual(
      ['codex~2'],
    )
    expect(ids([codex('codex', unregistered), codex('codex~1', { disabled: true })])).toEqual([])
  })

  it('leaves out an agent whose checks are off, but not another of its harness', () => {
    const off = { updateChecksOff: true as const }
    expect(ids([codex('codex', off), codex('codex~1')])).toEqual(['codex~1'])
    expect(ids([codex('codex', off), codex('codex~1', off)])).toEqual([])
  })
})

describe('skipped harness versions (#9397)', () => {
  const agy = (to: string, updateSkipped: boolean, overrides: Partial<AgentStatus> = {}) =>
    makeAgent('antigravity', {
      harnessName: 'Google Antigravity',
      cli: {
        command: 'agy',
        installed: { path: '/usr/bin/agy', version: '1.6.1', variable: null, problem: null },
        method: 'script',
        update: { version: to, command: 'agy update' },
      },
      updateSkipped,
      ...overrides,
    })

  it('only names skipped versions while update checks are on', () => {
    expect(skippedAgentVersion(agy('1.6.2', true))).toBe('1.6.2')
    expect(skippedAgentVersion(agy('1.6.2', false))).toBeNull()
    expect(skippedAgentVersion(agy('1.6.2', true, { updateChecksOff: true }))).toBeNull()
  })

  it('names a skipped version even when there is no update command', () => {
    const manual = agy('1.6.2', true)
    manual.cli = { ...manual.cli!, update: null, newerVersion: '1.6.2' }
    expect(skippedAgentVersion(manual)).toBe('1.6.2')
  })
})

describe('updates started from the Harness page (#6487)', () => {
  it('shows the native update command of a program the user installed', () => {
    const antigravity = makeAgent('antigravity', {
      harnessId: 'antigravity',
      harnessName: 'Google Antigravity',
      cli: {
        command: 'agy.exe',
        installed: {
          path: 'C:\\tools\\agy.exe',
          version: '1.5.31',
          variable: null,
          problem: null,
        },
        method: 'script',
        update: { version: '1.5.32', command: 'agy.exe update' },
      },
    })

    const offer = updateOffer(antigravity)
    expect(offer?.command).toBe('agy.exe update')
  })
})
