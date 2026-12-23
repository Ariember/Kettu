// Verifies LiveAgentControls and live-settings-agents projections without
// touching real user credentials, external hosts, or user config files.
import assert from 'node:assert/strict'
import console from 'node:console'
import { chmod, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { runnerImport as viteRunnerImport } from 'vite'

const kernelOverride = process.env.KETTU_TEST_KERNEL_FILE
const runnerImport = kernelOverride
  ? (entry, opts) =>
      viteRunnerImport(entry, {
        ...opts,
        define: { ...opts?.define, __KETTU_KERNEL_FILE__: JSON.stringify(kernelOverride) },
      })
  : (await import('./host-import.mjs')).runnerImport

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}

const {
  module: {
    LiveAgentControls,
    isAgentControlAction,
    readPairedHarnessProgram,
    resetPairedHarnessBinary,
    setPairedHarnessBinary,
    useFoundPairedHarnessBinary,
  },
} = await runnerImport(path.join(import.meta.dirname, 'live-agent-controls.ts'), options)
const {
  module: { hostSettingsPart },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/remote/host-admin.ts'),
  options,
)
const {
  module: { DEFAULT_SETTINGS },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'),
  options,
)

let settingsState = structuredClone(DEFAULT_SETTINGS)
const settings = {
  snapshot: () => settingsState,
  async mutate(update) {
    settingsState = update(settingsState)
  },
}

const secretKey = 'sk-secret-provider-token-never-leak'
const calls = []
const launchedTerminals = []
let failProviderKey = false
let claudePromptCacheTtl = '5m'
let codebuddySite = 'international'
let sharedAccountResult = 'other@example.invalid'
let pinnedByAgent = { 'claude-code': ['claude-sonnet-4-6'] }

const proxyHealth = {
  state: 'unreachable',
  proxyUrl: 'http://user:pass@127.0.0.1:7890/path?q=1',
  source: 'agent-custom',
  scope: 'agent',
  affectedAgents: ['codex'],
  errorCode: 'ECONNREFUSED',
  checkedAt: 1_700_000_000_000,
}

const statuses = [
  {
    id: 'claude-code',
    name: 'Claude Code',
    harnessId: 'claude-code',
    harnessName: 'Claude Code',
    isDefault: true,
    registered: true,
    state: 'ready',
    signIn: 'signed-in',
    sharesSignIn: true,
    credentialExpired: true,
    canClearCredentials: true,
    authMethods: [{ type: 'agent', id: 'oauth', name: 'Claude Account', delegated: true }],
    capabilities: { reports: true, listSessions: true, account: true },
    resets: {
      count: 2,
      each: [
        { id: 'credit-soon', until: 1_800_000_000_000 },
        { id: 'credit-never', until: null },
      ],
      observedAt: 1_700_000_000_000,
    },
    limits: [],
  },
  {
    id: 'codex',
    name: 'Codex',
    harnessId: 'codex',
    harnessName: 'Codex',
    isDefault: true,
    registered: true,
    state: 'ready',
    signIn: 'signed-in',
    authMethods: [],
    capabilities: { reports: false, listSessions: false, account: true },
    program: { command: 'codex', onPath: true },
    binaryCommand: 'codex',
    binaryPath: '/private/canary-never-in-overview/codex',
    binaryOverride: null,
    reason: null,
    limits: [],
  },
  {
    id: 'pi',
    name: 'Pi',
    harnessId: 'pi',
    harnessName: 'Pi',
    isDefault: true,
    registered: true,
    state: 'ready',
    signIn: 'signed-in',
    authMethods: [],
    capabilities: { reports: false, listSessions: false, account: false },
    providers: [
      {
        id: 'openai',
        name: 'OpenAI',
        methods: [
          { type: 'oauth', label: 'OAuth' },
          { type: 'key', label: 'API key' },
        ],
        accounts: [
          { id: 'cred-1', label: 'Work', method: 'oauth', needsAuth: false, active: true },
          { id: 'cred-2', label: 'Personal', method: 'key', needsAuth: false, active: false },
        ],
        loginCommand: 'pi auth login openai',
        usage: {
          state: 'ready',
          limits: [],
          balances: [{ label: 'Credits', amount: 12.5, currency: 'USD', expiresAt: null }],
          observedAt: 1_700_000_000_000,
          error: null,
        },
      },
    ],
    limits: [],
  },
  {
    id: 'codebuddy',
    name: 'Codebuddy',
    harnessId: 'codebuddy',
    harnessName: 'Codebuddy Code',
    isDefault: true,
    registered: true,
    state: 'ready',
    signIn: 'signed-in',
    authMethods: [
      {
        type: 'env',
        id: 'env-key',
        name: 'Environment variables',
        envVars: [
          { name: 'CODEBUDDY_API_KEY', optional: false, set: false },
          { name: 'CODEBUDDY_OPTIONAL_FLAG', optional: true, set: false },
        ],
      },
    ],
    capabilities: { reports: false, listSessions: false, account: true },
    limits: [],
  },
  {
    id: 'codebuddy~work',
    name: 'Work Codebuddy',
    harnessId: 'codebuddy',
    harnessName: 'Codebuddy Code',
    isDefault: false,
    registered: true,
    state: 'ready',
    signIn: 'signed-in',
    authMethods: [],
    capabilities: { reports: false, listSessions: false, account: true },
    limits: [],
  },
]

const port = {
  async request(method, params) {
    calls.push([method, params])
    switch (method) {
      case 'agents.list':
        return statuses
      case 'agents.options':
        return statuses.map((s) => ({
          agentId: s.id,
          config: [],
          remembered: {},
          pinned: pinnedByAgent[s.id] ?? [],
        }))
      case 'agents.lightAgents':
        return { agents: [] }
      case 'sessions.idleRelease':
        return null
      case 'agents.environment':
        return null
      case 'proxy.status':
        return proxyHealth
      case 'proxy.test':
        if (params.url === 'http://bad.invalid:8080') {
          return {
            status: 'unreachable',
            proxyUrl: 'http://user:pw@bad.invalid:8080',
            source: 'agent-custom',
            errorCode: 'ECONNREFUSED',
            latencyMs: 12,
          }
        }
        return {
          status: 'reachable',
          proxyUrl: 'http://user:pw@127.0.0.1:7890',
          source: 'agent-custom',
          latencyMs: 4.4,
        }
      case 'agents.clearCredentials':
        statuses[0].credentialExpired = false
        statuses[0].canClearCredentials = false
        return
      case 'agents.checkSharedAccount':
        if (params.accept) sharedAccountResult = null
        return { account: sharedAccountResult }
      case 'agents.providerAction':
        if (params.action === 'set-key' && failProviderKey) {
          throw new Error(`rejected key ${secretKey}`)
        }
        return
      case 'agents.spendReset':
        return { code: 'reset' }
      case 'agents.refreshLimits':
        return
      case 'agents.refreshAccount':
        return
      case 'agents.claudeSettings':
        return {
          defaultWindow: 200_000,
          compact: [{ model: 'claude-sonnet-4-6', name: 'Sonnet 4.6', window: 150_000 }],
          promptCacheTtl: claudePromptCacheTtl,
        }
      case 'agents.setClaudeSetting':
        if (params.change.setting === 'promptCacheTtl') {
          claudePromptCacheTtl = params.change.value
        }
        return
      case 'agents.codebuddySettings':
        return {
          site: codebuddySite,
          otherSite: null,
          shellOverrides: ['CODEBUDDY_INTERNET_ENVIRONMENT'],
        }
      case 'agents.setCodebuddySite':
        codebuddySite = params.change.site
        return
      case 'agents.readFirstOptions':
        return
      case 'agents.listSessions':
        return {
          sessions: [
            {
              acpSessionId: 'sess-1',
              title: 'Refactor proxy',
              updatedAt: '2026-12-22T10:00:00.000Z',
              imported: false,
              cwd: '/workspace/app',
              messageCount: 7,
              model: 'claude-sonnet-4-6',
              held: true,
            },
          ],
          nextCursor: 'cursor-2',
        }
      case 'agents.pinModel': {
        const cur = new Set(pinnedByAgent[params.agentId] ?? [])
        if (params.pinned) cur.add(params.model)
        else cur.delete(params.model)
        pinnedByAgent[params.agentId] = [...cur]
        return
      }
      case 'agents.setPinnedModels':
        pinnedByAgent[params.agentId] = [...params.models]
        return
      case 'agents.draftReport':
        return {
          draft: 'Proxy connection refused while starting Codex.',
          agent: 'Claude Code',
          fallbackFrom: 'Codex',
        }
      case 'agents.details':
        return {
          config: [
            {
              id: 'folder',
              path: '/workspace/home/.claude',
              exists: true,
              env: null,
              chosen: false,
            },
            {
              id: 'settings',
              path: '/workspace/home/.claude/settings.json',
              exists: true,
              env: null,
              chosen: false,
            },
            {
              id: 'instructions',
              path: '/workspace/home/.claude/CLAUDE.md',
              exists: false,
              env: null,
              chosen: false,
            },
          ],
        }
      default:
        throw new Error(`unexpected host method: ${method}`)
    }
  },
}

const copiedCommands = []
const revealedPlaces = []
const envWrites = []
let failAgentEnv = false
const controls = new LiveAgentControls(port, settings, {
  launchProviderTerminal: async (agentId, command, providerId) => {
    launchedTerminals.push([agentId, command, providerId])
  },
  copyProviderCommand: async (command) => {
    copiedCommands.push(command)
  },
  revealPlace: async (target, isDirectory) => {
    revealedPlaces.push([target, isDirectory])
    return true
  },
  setAgentEnv: async (agentId, variable, value) => {
    if (failAgentEnv) {
      throw new Error(`storage failed with ${secretKey}`)
    }
    envWrites.push([agentId, variable, value !== null])
    const agent = statuses.find((item) => item.id === agentId)
    const entry = agent?.authMethods
      ?.find((m) => m.type === 'env')
      ?.envVars?.find((v) => v.name === variable)
    if (entry) entry.set = value !== null
  },
})

assert.equal(isAgentControlAction('proxyTest'), true)
assert.equal(isAgentControlAction('unknownAction'), false)

// 1. Proxy status & test sanitize credentials from URLs.
const pStatus = await controls.handle('proxyStatus', { action: 'proxyStatus' })
assert.equal(pStatus.state, 'unreachable')
assert.equal(pStatus.proxyUrl, 'http://127.0.0.1:7890')
assert(!JSON.stringify(pStatus).includes('pass'))

const pReach = await controls.handle('proxyTest', {
  action: 'proxyTest',
  agentId: 'codex',
  url: 'http://user:pw@127.0.0.1:7890',
})
assert.deepEqual(pReach, {
  status: 'reachable',
  proxyUrl: 'http://127.0.0.1:7890',
  source: 'agent-custom',
  latencyMs: 4,
  errorCode: null,
  issue: null,
})

const pFail = await controls.handle('proxyTest', {
  action: 'proxyTest',
  url: 'http://bad.invalid:8080',
})
assert.equal(pFail.status, 'unreachable')
assert.equal(pFail.proxyUrl, 'http://bad.invalid:8080')
assert.equal(pFail.errorCode, 'ECONNREFUSED')

// 2. Agent panel projects providers, HMAC loginKey, resets, and proxy outage flag.
const piPanel = await controls.handle('agentPanel', { action: 'agentPanel', agentId: 'pi' })
assert.equal(piPanel.providers.length, 1)
assert.equal(piPanel.providers[0].canSetKey, true)
assert.match(piPanel.providers[0].loginKey, /^[0-9a-f]{64}$/)
assert.equal(piPanel.providers[0].usage.balances[0].amount, 12.5)

const codexPanel = await controls.handle('agentPanel', { action: 'agentPanel', agentId: 'codex' })
assert.equal(codexPanel.proxyAffected, true)

// 3. Provider terminal sign-in requires valid host HMAC key.
await assert.rejects(
  controls.handle('agentProviderSignIn', {
    action: 'agentProviderSignIn',
    agentId: 'pi',
    providerId: 'openai',
    key: '0'.repeat(64),
    confirmed: true,
  }),
  { code: 'operation_restricted' },
)
await controls.handle('agentProviderSignIn', {
  action: 'agentProviderSignIn',
  agentId: 'pi',
  providerId: 'openai',
  key: piPanel.providers[0].loginKey,
  confirmed: true,
})
assert.deepEqual(launchedTerminals, [['pi', 'pi auth login openai', 'openai']])
const copiedRes = await controls.handle('agentProviderSignIn', {
  action: 'agentProviderSignIn',
  agentId: 'pi',
  providerId: 'openai',
  key: piPanel.providers[0].loginKey,
  confirmed: true,
  mode: 'copy',
})
assert.deepEqual(copiedRes, { mode: 'copy' })
assert.deepEqual(copiedCommands, ['pi auth login openai'])
await assert.rejects(
  controls.handle('agentProviderSignIn', {
    action: 'agentProviderSignIn',
    agentId: 'pi',
    providerId: 'openai',
    key: piPanel.providers[0].loginKey,
    confirmed: true,
    mode: 'invalid',
  }),
  { code: 'invalid_request' },
)

// 4. Provider actions: activate, logout, set-key (redacted on failure).
await controls.handle('agentProviderAction', {
  action: 'agentProviderAction',
  agentId: 'pi',
  providerId: 'openai',
  op: 'activate',
  credentialId: 'cred-2',
})
await controls.handle('agentProviderAction', {
  action: 'agentProviderAction',
  agentId: 'pi',
  providerId: 'openai',
  op: 'set-key',
  key: secretKey,
})
failProviderKey = true
await assert.rejects(
  controls.handle('agentProviderAction', {
    action: 'agentProviderAction',
    agentId: 'pi',
    providerId: 'openai',
    op: 'set-key',
    key: secretKey,
  }),
  (err) => err.code === 'request_failed' && !String(err).includes(secretKey),
)
failProviderKey = false

// 5. Clear credentials & recovery postClearAction.
const cleared = await controls.handle('agentClearCredentials', {
  action: 'agentClearCredentials',
  agentId: 'claude-code',
})
assert.equal(cleared.postClearAction.kind, 'authenticate')
assert.match(cleared.postClearAction.key, /^[0-9a-f]{64}$/)
// Second clear is refused because credentialExpired is now false.
await assert.rejects(
  controls.handle('agentClearCredentials', {
    action: 'agentClearCredentials',
    agentId: 'claude-code',
  }),
  { code: 'operation_restricted' },
)

// 6. Shared account detection & acceptance.
const sharedBefore = await controls.handle('agentCheckSharedAccount', {
  action: 'agentCheckSharedAccount',
  agentId: 'claude-code',
})
assert.equal(sharedBefore.account, 'other@example.invalid')
const sharedAfter = await controls.handle('agentCheckSharedAccount', {
  action: 'agentCheckSharedAccount',
  agentId: 'claude-code',
  accept: 'other@example.invalid',
})
assert.equal(sharedAfter.account, null)
assert.ok(sharedAfter.overview)

// 7. Spend reset credit requires confirmation and live creditId, refreshes limits on reset.
await assert.rejects(
  controls.handle('agentSpendReset', {
    action: 'agentSpendReset',
    agentId: 'claude-code',
    creditId: 'credit-soon',
    requestId: 'req-1',
    confirmed: false,
  }),
  { code: 'invalid_request' },
)
await assert.rejects(
  controls.handle('agentSpendReset', {
    action: 'agentSpendReset',
    agentId: 'claude-code',
    creditId: 'stale-credit',
    requestId: 'req-1',
    confirmed: true,
  }),
  { code: 'conflict' },
)
calls.length = 0
const spent = await controls.handle('agentSpendReset', {
  action: 'agentSpendReset',
  agentId: 'claude-code',
  creditId: 'credit-soon',
  requestId: 'req-uuid-1',
  confirmed: true,
})
assert.equal(spent.code, 'reset')
assert.ok(calls.some(([m, p]) => m === 'agents.spendReset' && p.requestId === 'req-uuid-1'))
assert.ok(calls.some(([m]) => m === 'agents.refreshLimits'))

// 8. Claude settings read & write.
const claudeRead = await controls.handle('agentClaudeSettings', {
  action: 'agentClaudeSettings',
  agentId: 'claude-code',
})
assert.equal(claudeRead.status, 'ready')
assert.equal(claudeRead.promptCacheTtl, '5m')
const claudeUpdated = await controls.handle('agentSetClaudeSetting', {
  action: 'agentSetClaudeSetting',
  agentId: 'claude-code',
  setting: 'promptCacheTtl',
  value: '1h',
})
assert.equal(claudeUpdated.promptCacheTtl, '1h')
const claudeUnsupported = await controls.handle('agentClaudeSettings', {
  action: 'agentClaudeSettings',
  agentId: 'codex',
})
assert.equal(claudeUnsupported.status, 'unsupported')

// 9. Codebuddy settings read & write (key-only refuses automatic).
const cbRead = await controls.handle('agentCodebuddySettings', {
  action: 'agentCodebuddySettings',
  agentId: 'codebuddy',
})
assert.equal(cbRead.site, 'international')
assert.deepEqual(cbRead.shellOverrides, ['CODEBUDDY_INTERNET_ENVIRONMENT'])
const cbUpdated = await controls.handle('agentSetCodebuddySite', {
  action: 'agentSetCodebuddySite',
  agentId: 'codebuddy',
  site: 'china',
})
assert.equal(cbUpdated.site, 'china')
await assert.rejects(
  controls.handle('agentSetCodebuddySite', {
    action: 'agentSetCodebuddySite',
    agentId: 'codebuddy~work',
    site: 'automatic',
  }),
  { code: 'invalid_request' },
)

// 10. List sessions (including allFolders fallback when no projectPath is open).
const page = await controls.handle('agentListSessions', {
  action: 'agentListSessions',
  agentId: 'claude-code',
  projectPath: '/workspace/app',
  allFolders: true,
})
assert.equal(page.sessions.length, 1)
assert.equal(page.sessions[0].sessionId, 'sess-1')
assert.equal(page.sessions[0].held, true)
assert.equal(page.nextCursor, 'cursor-2')
const allFoldersFallback = await controls.handle('agentListSessions', {
  action: 'agentListSessions',
  agentId: 'claude-code',
  allFolders: true,
})
assert.equal(allFoldersFallback.sessions.length, 1)
await assert.rejects(
  controls.handle('agentListSessions', {
    action: 'agentListSessions',
    agentId: 'claude-code',
  }),
  { code: 'invalid_request' },
)
await assert.rejects(
  controls.handle('agentListSessions', {
    action: 'agentListSessions',
    agentId: 'codex',
    projectPath: '/workspace/app',
  }),
  { code: 'unsupported_op' },
)

// 11. Pin model, reorder pinned models, reorder agents.
const pinnedOverview = await controls.handle('agentPinModel', {
  action: 'agentPinModel',
  agentId: 'claude-code',
  model: 'claude-opus-4-6',
  pinned: true,
})
assert.deepEqual(pinnedOverview.agents.find((a) => a.id === 'claude-code').pinnedModels, [
  'claude-sonnet-4-6',
  'claude-opus-4-6',
])
const reorderedPins = await controls.handle('agentReorderPinnedModels', {
  action: 'agentReorderPinnedModels',
  agentId: 'claude-code',
  models: ['claude-opus-4-6', 'claude-sonnet-4-6'],
})
assert.deepEqual(reorderedPins.agents.find((a) => a.id === 'claude-code').pinnedModels, [
  'claude-opus-4-6',
  'claude-sonnet-4-6',
])
const reorderedAgents = await controls.handle('agentReorderAgents', {
  action: 'agentReorderAgents',
  order: ['pi', 'codex', 'claude-code'],
})
assert.deepEqual(
  reorderedAgents.agents.slice(0, 3).map((a) => a.id),
  ['pi', 'codex', 'claude-code'],
)

// 12. Draft report.
const draft = await controls.handle('agentDraftReport', {
  action: 'agentDraftReport',
  origin: 'error',
  sessionId: null,
  agentId: 'codex',
  error: 'ECONNREFUSED',
  language: 'en',
})
assert.deepEqual(draft, {
  draft: 'Proxy connection refused while starting Codex.',
  agent: 'Claude Code',
  fallbackFrom: 'Codex',
})

// 13. Agent program inspection, custom binary selection (including Node scripts), reset, and use-found.
for (const action of [
  'agentProgram',
  'agentSetBinary',
  'agentResetBinary',
  'agentUseFoundBinary',
]) {
  assert.equal(isAgentControlAction(action), true, action)
}
const tmpBinDir = await mkdtemp(path.join(os.tmpdir(), 'kettu-agent-bin-ctrl-'))
try {
  const customScript = path.join(tmpBinDir, 'codex-entry.cjs')
  const foundExe = path.join(tmpBinDir, process.platform === 'win32' ? 'codex.cmd' : 'codex')
  const plainText = path.join(tmpBinDir, 'notes.txt')
  const subDir = path.join(tmpBinDir, 'dir.cjs')
  await mkdir(subDir)
  await writeFile(customScript, 'module.exports = {}\n', { mode: 0o644 })
  await writeFile(plainText, 'not runnable\n', { mode: 0o644 })
  await writeFile(
    foundExe,
    process.platform === 'win32' ? '@echo off\r\n' : '#!/bin/sh\necho ok\n',
    { mode: 0o755 },
  )
  if (process.platform !== 'win32') {
    await chmod(customScript, 0o644)
    await chmod(plainText, 0o644)
    await chmod(foundExe, 0o755)
  }

  // Dedicated program read shows resolved path; overview NEVER leaks raw paths.
  const initialProgram = await controls.handle('agentProgram', {
    action: 'agentProgram',
    harnessId: 'codex',
  })
  assert.equal(initialProgram.harnessId, 'codex')
  assert.equal(initialProgram.canChoose, true)
  assert.equal(initialProgram.customProgram, false)
  assert.equal(initialProgram.path, '/private/canary-never-in-overview/codex')

  // Selecting a Node CLI script (.cjs) succeeds and updates host settings.
  const setRes = await controls.handle('agentSetBinary', {
    action: 'agentSetBinary',
    harnessId: 'codex',
    path: customScript,
  })
  assert.equal(setRes.harnessId, 'codex')
  assert.equal(setRes.program.customProgram, true)
  assert.equal(setRes.program.path, path.resolve(customScript))
  assert.equal(settingsState.agents.codex?.binaryPath, path.resolve(customScript))
  assert.equal(setRes.overview.harnesses.find((h) => h.id === 'codex')?.customProgram, true)
  assert.equal(
    JSON.stringify(setRes.overview).includes('canary-never-in-overview'),
    false,
    'overview must never leak raw host binary paths',
  )
  assert.equal(
    JSON.stringify(setRes.overview).includes('codex-entry.cjs'),
    false,
    'overview must never leak chosen binary file path',
  )

  // Non-runnable file, directory, relative path, and harness without a program are rejected.
  for (const badPath of [plainText, subDir, 'relative/codex.cjs', null]) {
    await assert.rejects(
      controls.handle('agentSetBinary', {
        action: 'agentSetBinary',
        harnessId: 'codex',
        path: badPath,
      }),
      { code: 'invalid_path' },
    )
  }
  await assert.rejects(
    controls.handle('agentSetBinary', {
      action: 'agentSetBinary',
      harnessId: 'pi',
      path: customScript,
    }),
    { code: 'operation_restricted' },
  )

  // Reset clears the custom binary override back to default.
  const resetRes = await controls.handle('agentResetBinary', {
    action: 'agentResetBinary',
    harnessId: 'codex',
  })
  assert.equal(resetRes.program.customProgram, false)
  assert.equal(settingsState.agents.codex?.binaryPath, undefined)
  assert.equal(resetRes.overview.harnesses.find((h) => h.id === 'codex')?.customProgram, false)

  // Use-found accepts only the exact path reported by the host in reason.missing.found.
  const codexStatus = statuses.find((s) => s.id === 'codex')
  codexStatus.reason = {
    kind: 'cannot-run',
    why: 'missing',
    missing: { path: path.join(tmpBinDir, 'deleted-codex'), found: foundExe },
  }
  await assert.rejects(
    controls.handle('agentUseFoundBinary', {
      action: 'agentUseFoundBinary',
      harnessId: 'codex',
      path: customScript,
    }),
    { code: 'conflict' },
  )
  const usedFound = await controls.handle('agentUseFoundBinary', {
    action: 'agentUseFoundBinary',
    harnessId: 'codex',
    path: foundExe,
  })
  assert.equal(usedFound.program.customProgram, true)
  assert.equal(usedFound.program.path, path.resolve(foundExe))
  assert.equal(settingsState.agents.codex?.binaryPath, path.resolve(foundExe))

  // Paired-host helpers delegate to paired host admin without local filesystem probing.
  let remoteSettings = structuredClone(DEFAULT_SETTINGS)
  const remoteAdminCalls = []
  const remoteAdmin = {
    async get() {
      return hostSettingsPart(remoteSettings)
    },
    async setAgentBinary(harnessId, filePath) {
      remoteAdminCalls.push(['setAgentBinary', harnessId, filePath])
      remoteSettings = {
        ...remoteSettings,
        agents: { ...remoteSettings.agents, [harnessId]: { binaryPath: filePath } },
      }
      return hostSettingsPart(remoteSettings)
    },
    async update(patch) {
      remoteAdminCalls.push(['update', patch])
      if (patch.agents?.codex?.binaryPath === null) {
        const next = { ...remoteSettings.agents }
        delete next.codex
        remoteSettings = { ...remoteSettings, agents: next }
      }
      return hostSettingsPart(remoteSettings)
    },
  }
  const remoteRead = await readPairedHarnessProgram(port, remoteAdmin, 'codex')
  assert.equal(remoteRead.foundPath, foundExe)
  const remoteSet = await setPairedHarnessBinary(
    port,
    remoteAdmin,
    'codex',
    '/remote/bin/codex.mjs',
  )
  assert.equal(remoteSet.customProgram, true)
  assert.equal(remoteSet.path, '/remote/bin/codex.mjs')
  const remoteReset = await resetPairedHarnessBinary(port, remoteAdmin, 'codex')
  assert.equal(remoteReset.customProgram, false)
  await assert.rejects(
    useFoundPairedHarnessBinary(port, remoteAdmin, 'codex', '/remote/other/codex'),
    { code: 'conflict' },
  )
  const remoteFound = await useFoundPairedHarnessBinary(port, remoteAdmin, 'codex', foundExe)
  assert.equal(remoteFound.customProgram, true)
  assert.equal(remoteFound.path, foundExe)
  assert.deepEqual(remoteAdminCalls, [
    ['setAgentBinary', 'codex', '/remote/bin/codex.mjs'],
    ['update', { agents: { codex: { binaryPath: null } } }],
    ['setAgentBinary', 'codex', foundExe],
  ])
} finally {
  await rm(tmpBinDir, { recursive: true, force: true })
}

// Config place reveal re-reads host `agents.details` without accepting client paths.
assert.equal(isAgentControlAction('agentRevealPlace'), true)
const revealedFolder = await controls.handle('agentRevealPlace', {
  action: 'agentRevealPlace',
  agentId: 'claude-code',
  placeId: 'folder',
})
assert.deepEqual(revealedFolder, { ok: true })
const revealedSettings = await controls.handle('agentRevealPlace', {
  action: 'agentRevealPlace',
  agentId: 'claude-code',
  placeId: 'settings',
})
assert.deepEqual(revealedSettings, { ok: true })
assert.deepEqual(revealedPlaces, [
  ['/workspace/home/.claude', true],
  ['/workspace/home/.claude/settings.json', false],
])
await assert.rejects(
  controls.handle('agentRevealPlace', {
    action: 'agentRevealPlace',
    agentId: 'claude-code',
    placeId: 'instructions',
  }),
  { code: 'not_found' },
)
await assert.rejects(
  controls.handle('agentRevealPlace', {
    action: 'agentRevealPlace',
    agentId: 'claude-code',
    placeId: '../etc/passwd',
  }),
  { code: 'invalid_request' },
)
await assert.rejects(
  controls.handle('agentRevealPlace', {
    action: 'agentRevealPlace',
    agentId: 'claude-code',
    placeId: 'folder',
    path: '/arbitrary/path',
  }),
  { code: 'unexpected_field' },
)

// Provider-encoded model IDs pin and reorder cleanly through agent controls.
const pinnedProviderModel = 'kettu-provider:relay-1/claude-sonnet-4-6'
const afterProviderPin = await controls.handle('agentPinModel', {
  action: 'agentPinModel',
  agentId: 'claude-code',
  model: pinnedProviderModel,
  pinned: true,
})
assert.ok(
  afterProviderPin.agents
    .find((a) => a.id === 'claude-code')
    .pinnedModels.includes(pinnedProviderModel),
)

// Harness capabilities matrix is projected directly from @shared/harness-capabilities.
const piCapPanel = await controls.handle('agentPanel', {
  action: 'agentPanel',
  agentId: 'pi',
})
assert.equal(piCapPanel.capabilities.length, 12)
assert.equal(piCapPanel.capabilitiesSummary.total, 12)
assert.equal(piCapPanel.capabilities.find((c) => c.id === 'mcp')?.note, 'piExtensionRequired')
assert.equal(piCapPanel.capabilities.find((c) => c.id === 'mcp')?.status, 'partial')

// Pi permission modes toggle validates strictly and persists through settings.agents.pi.
assert.equal(isAgentControlAction('agentSetPiPermissionModes'), true)
const piOn = await controls.handle('agentSetPiPermissionModes', {
  action: 'agentSetPiPermissionModes',
  enabled: true,
})
assert.equal(piOn.piPermissionModes, true)
assert.equal(piOn.agents.find((a) => a.id === 'pi')?.takesOptionalPermissionModes, true)
assert.equal(piOn.agents.find((a) => a.id === 'claude-code')?.takesOptionalPermissionModes, false)
assert.equal(settingsState.agents.pi?.permissionModes, true)
const piOff = await controls.handle('agentSetPiPermissionModes', {
  action: 'agentSetPiPermissionModes',
  enabled: false,
})
assert.equal(piOff.piPermissionModes, false)
await assert.rejects(
  controls.handle('agentSetPiPermissionModes', {
    action: 'agentSetPiPermissionModes',
    enabled: 'yes',
  }),
  { code: 'invalid_request' },
)

// Declared agent env vars save/clear via MarketKeys without leaking values or raw errors.
assert.equal(isAgentControlAction('agentSetEnv'), true)
const afterEnvSet = await controls.handle('agentSetEnv', {
  action: 'agentSetEnv',
  agentId: 'codebuddy',
  variable: 'CODEBUDDY_API_KEY',
  value: `  ${secretKey}  `,
})
assert.ok(!JSON.stringify(afterEnvSet).includes(secretKey))
assert.equal(
  afterEnvSet.agents
    .find((a) => a.id === 'codebuddy')
    ?.signInMethods.find((m) => m.kind === 'env')
    ?.variables.find((v) => v.name === 'CODEBUDDY_API_KEY')?.set,
  true,
)
const afterEnvClear = await controls.handle('agentSetEnv', {
  action: 'agentSetEnv',
  agentId: 'codebuddy',
  variable: 'CODEBUDDY_API_KEY',
  value: null,
})
assert.equal(
  afterEnvClear.agents
    .find((a) => a.id === 'codebuddy')
    ?.signInMethods.find((m) => m.kind === 'env')
    ?.variables.find((v) => v.name === 'CODEBUDDY_API_KEY')?.set,
  false,
)
assert.deepEqual(envWrites, [
  ['codebuddy', 'CODEBUDDY_API_KEY', true],
  ['codebuddy', 'CODEBUDDY_API_KEY', false],
])
await assert.rejects(
  controls.handle('agentSetEnv', {
    action: 'agentSetEnv',
    agentId: 'codebuddy',
    variable: 'UNDECLARED_VAR',
    value: 'placeholder-value',
  }),
  { code: 'operation_restricted' },
)
await assert.rejects(
  controls.handle('agentSetEnv', {
    action: 'agentSetEnv',
    agentId: 'codebuddy',
    variable: 'CODEBUDDY_API_KEY',
    value: '   ',
  }),
  { code: 'invalid_request' },
)
failAgentEnv = true
try {
  await assert.rejects(
    controls.handle('agentSetEnv', {
      action: 'agentSetEnv',
      agentId: 'codebuddy',
      variable: 'CODEBUDDY_API_KEY',
      value: secretKey,
    }),
    (err) => err?.code === 'request_failed' && !String(err.message).includes(secretKey),
  )
} finally {
  failAgentEnv = false
}
const controlsWithoutEnv = new LiveAgentControls(port, settings)
await assert.rejects(
  controlsWithoutEnv.handle('agentSetEnv', {
    action: 'agentSetEnv',
    agentId: 'codebuddy',
    variable: 'CODEBUDDY_API_KEY',
    value: 'placeholder-value',
  }),
  { code: 'unsupported_op' },
)

console.log(
  'Agent controls, proxy test, sign-in recovery, settings, pins, binary, reveal, env, capabilities, Pi modes and draft report passed.',
)
