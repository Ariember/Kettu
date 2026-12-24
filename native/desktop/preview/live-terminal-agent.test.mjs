// Unit tests for live-terminal-agent helpers (command normalization, transcript parsing,
// single-use reply grants, and cross-tab idle reuse / LRU eviction selection).
// Run alone with `node native/desktop/preview/live-terminal-agent.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path from 'node:path'

export async function verifyLiveTerminalAgent(mod) {
  const {
    AGENT_TAB_IDLE_AFTER_MS,
    PendingReplyRegistry,
    extractReplyBlockCommand,
    isCommandLanguage,
    isTranscriptLanguage,
    normalizeReplyCommand,
    parseCreateFolder,
    parsePutCommand,
    parseRunProjectScriptRequest,
    parseRunReplyRequest,
    selectEvictionVictims,
    selectReusableAgentTab,
    validateAgentRunCall,
    validateTerminalCallShape,
  } = mod

  // 1. Shell language allowlist matches upstream command.ts on POSIX and Windows.
  for (const lang of ['sh', 'bash', 'zsh', 'shell', 'console', 'shell-session', 'shellsession']) {
    assert.equal(isCommandLanguage(lang, 'darwin'), true)
    assert.equal(isCommandLanguage(lang, 'linux'), true)
    assert.equal(isCommandLanguage(lang, 'win32'), true)
    assert.equal(isCommandLanguage(lang.toUpperCase(), 'linux'), true)
  }
  for (const lang of ['powershell', 'pwsh', 'ps1', 'cmd', 'bat']) {
    assert.equal(isCommandLanguage(lang, 'win32'), true)
    assert.equal(isCommandLanguage(lang, 'darwin'), false)
    assert.equal(isCommandLanguage(lang, 'linux'), false)
  }
  for (const bad of ['', 'python', 'javascript', 'ts', 'json', 'text']) {
    assert.equal(isCommandLanguage(bad, 'win32'), false)
    assert.equal(isCommandLanguage(bad, 'linux'), false)
  }

  for (const lang of ['console', 'shell-session', 'shellsession', 'CONSOLE']) {
    assert.equal(isTranscriptLanguage(lang), true)
  }
  for (const lang of ['sh', 'bash', 'powershell']) {
    assert.equal(isTranscriptLanguage(lang), false)
  }

  // 2. Transcript `$ ` extraction, CRLF standardization, single trailing newline strip, and safety checks.
  assert.equal(extractReplyBlockCommand('echo hi\r\n', 'sh', 'linux'), 'echo hi')
  assert.equal(extractReplyBlockCommand('echo a\r\necho b\r\n', 'bash', 'linux'), 'echo a\necho b')
  assert.equal(extractReplyBlockCommand('echo a\n\n', 'sh', 'linux'), 'echo a\n')
  assert.equal(
    extractReplyBlockCommand(
      '$ npm test\r\nPASS all tests\r\n$ npm run build\r\nDone\r\n',
      'console',
      'linux',
    ),
    'npm test\nnpm run build',
  )
  assert.equal(
    extractReplyBlockCommand('$ echo ok\noutput\n$not-a-cmd\n', 'shell-session', 'linux'),
    'echo ok',
  )
  assert.equal(extractReplyBlockCommand('Write-Host ok\r\n', 'pwsh', 'win32'), 'Write-Host ok')
  assert.equal(extractReplyBlockCommand('Write-Host ok\r\n', 'pwsh', 'darwin'), null)

  // Rejects empty, control characters, stray CR, bidi/zero-width/Unicode-Tag obfuscation, surrogates, overlong.
  for (const unsafe of [
    '',
    '   \n\t  ',
    'echo ok\x00',
    'echo ok\x1b[31m',
    'echo ok\rrm -rf /',
    'echo \u202eok',
    'echo \u200bok',
    'echo \u{E0001}ok',
    '\ufeffecho ok',
    'echo \ud800bad',
    'x'.repeat(16 * 1024 + 1),
  ]) {
    assert.equal(
      normalizeReplyCommand(unsafe),
      null,
      `Expected reject for ${JSON.stringify(unsafe)}`,
    )
    assert.equal(
      extractReplyBlockCommand(unsafe, 'sh', 'linux'),
      null,
      `Expected block extract reject for ${JSON.stringify(unsafe)}`,
    )
  }
  // Transcript block with no `$ ` lines is empty -> rejected.
  assert.equal(extractReplyBlockCommand('plain output only\n', 'console', 'linux'), null)

  // 3. parseRunReplyRequest allows direct run without extra confirmation (confirmed optional/true),
  //    requires boolean notify, valid anchor & safe command.
  const parsed = parseRunReplyRequest({
    anchor: 'entry-1',
    command: 'echo 1\r\necho 2\r\n',
    notify: false,
  })
  assert.deepEqual(parsed, { anchor: 'entry-1', command: 'echo 1\necho 2', notify: false })
  assert.deepEqual(
    parseRunReplyRequest({
      anchor: 'entry-1',
      command: 'echo ok',
      notify: true,
      confirmed: true,
    }),
    { anchor: 'entry-1', command: 'echo ok', notify: true },
  )
  for (const bad of [
    { anchor: 'a', command: 'echo 1', notify: true, confirmed: false },
    { anchor: 'a', command: 'echo 1', notify: true, confirmed: 'yes' },
    { anchor: 'a', command: 'echo 1', notify: 'yes' },
    { anchor: '   ', command: 'echo 1', notify: true },
    { anchor: 'a\nb', command: 'echo 1', notify: true },
    { anchor: 'a', command: 'echo\u202e1', notify: true },
    { anchor: 'a', command: 'echo\u{E0001}1', notify: true },
  ]) {
    assert.throws(() => parseRunReplyRequest(bad), { code: 'invalid_request' })
  }

  // 3b. parseCreateFolder, parsePutCommand (run: false only), parseRunProjectScriptRequest.
  assert.equal(parseCreateFolder(undefined), undefined)
  assert.equal(parseCreateFolder('packages/ui'), 'packages/ui')
  for (const badFolder of ['/abs', '\\abs', 'C:\\repo', '../up', 'a/../b', 'a\x00b']) {
    assert.throws(() => parseCreateFolder(badFolder), { code: 'invalid_request' })
  }
  assert.equal(parsePutCommand(undefined), undefined)
  assert.deepEqual(parsePutCommand({ text: 'echo hi\r\n', run: false }), {
    text: 'echo hi',
    run: false,
  })
  for (const badCmd of [
    'echo hi',
    { text: 'echo hi', run: true },
    { text: 'echo hi' },
    { text: 'echo hi', run: false, extra: 1 },
    { text: 'echo\u202ehi', run: false },
  ]) {
    assert.throws(() => parsePutCommand(badCmd), { code: 'invalid_request' })
  }
  assert.deepEqual(parseRunProjectScriptRequest({ scriptId: 'dev-script' }), {
    scriptId: 'dev-script',
  })
  for (const badScript of [{}, { scriptId: '' }, { scriptId: 'a\nb' }]) {
    assert.throws(() => parseRunProjectScriptRequest(badScript), { code: 'invalid_request' })
  }

  // 4. PendingReplyRegistry enforces exact scope + single-use consumption.
  const registry = new PendingReplyRegistry()
  const grant = registry.register({
    rowId: 0,
    sessionId: 's1',
    workspace: '/repo',
    command: 'npm test',
  })
  assert.equal(
    registry.consume({ rowId: 0, sessionId: 's1', workspace: '/repo', command: 'npm run evil' }),
    false,
  )
  assert.equal(
    registry.consume({ rowId: 1, sessionId: 's1', workspace: '/repo', command: 'npm test' }),
    false,
  )
  assert.equal(
    registry.consume({ rowId: 0, sessionId: 's2', workspace: '/repo', command: 'npm test' }),
    false,
  )
  assert.equal(
    registry.consume({ rowId: 0, sessionId: 's1', workspace: '/repo', command: 'npm test' }),
    true,
  )
  // Second consume must fail (no replay).
  assert.equal(
    registry.consume({ rowId: 0, sessionId: 's1', workspace: '/repo', command: 'npm test' }),
    false,
  )
  grant.release()
  const grant2 = registry.register({
    rowId: 0,
    sessionId: 's1',
    workspace: '/repo',
    command: 'echo ok',
  })
  grant2.release()
  assert.equal(
    registry.consume({ rowId: 0, sessionId: 's1', workspace: '/repo', command: 'echo ok' }),
    false,
  )

  // 5. validateTerminalCallShape & validateAgentRunCall reject malformed calls.
  assert.equal(validateTerminalCallShape({ kind: 'running', sessionId: '' }), true)
  assert.equal(validateTerminalCallShape({ kind: 'running', sessionId: 's1' }), false)
  assert.equal(validateTerminalCallShape(null), false)
  assert.equal(validateTerminalCallShape({ kind: 'unknown', sessionId: 's1' }), false)
  assert.equal(validateTerminalCallShape({ kind: 'list', sessionId: '' }), false)
  assert.equal(
    validateTerminalCallShape({ kind: 'read', sessionId: 's1', terminalId: 't1', lines: 0 }),
    false,
  )
  assert.equal(
    validateTerminalCallShape({
      kind: 'input',
      sessionId: 's1',
      terminalId: 't1',
      text: 'echo \u{E0001}tag',
      enter: true,
    }),
    false,
  )
  assert.equal(validateTerminalCallShape({ kind: 'list', sessionId: 's1' }), true)
  assert(
    'error' in
      validateAgentRunCall({
        kind: 'run',
        sessionId: 's1',
        agentId: 'codex',
        folder: '/a',
        command: 'echo \u{E0001}tag',
      }),
  )
  assert(
    'error' in
      validateAgentRunCall({
        kind: 'run',
        sessionId: 's1',
        agentId: 'codex',
        folder: '/a',
        command: 'echo ok',
        name: 'tab\u{E0001}',
      }),
  )
  assert.notEqual(mod.validateScriptCommand('echo \u{E0001}tag'), null)
  assert(
    'error' in
      validateAgentRunCall({
        kind: 'run',
        sessionId: 's1',
        agentId: 'codex',
        folder: '/a',
        command: 'echo\nbad',
      }),
  )
  assert(
    'error' in
      validateAgentRunCall({
        kind: 'run',
        sessionId: 's1',
        agentId: 'codex',
        folder: '/a',
        command: 'echo ok',
        name: 'x'.repeat(41),
      }),
  )
  assert.deepEqual(
    validateAgentRunCall({
      kind: 'run',
      sessionId: 's1',
      agentId: 'codex',
      folder: '/a',
      command: 'echo ok',
      name: ' dev ',
    }),
    { name: 'dev' },
  )

  // 6. Idle agent tab reuse & LRU eviction priority.
  const now = 10_000
  const makeTab = (id, overrides = {}) => {
    const { info: infoOverrides, ...rest } = overrides
    return {
      id: 0,
      workspace: '/repo',
      session: 's1',
      detached: false,
      lastUsedAt: 5_000,
      lastOutputAt: 5_000,
      commandTypedAt: 5_000,
      commandCompleted: true,
      activeWaiters: 0,
      ...rest,
      info: {
        id,
        projectPath: '/repo',
        sessionId: 's1',
        shell: 'bash',
        title: 'bash',
        name: null,
        namedBy: null,
        busy: false,
        exitCode: null,
        createdAt: 1,
        owner: { agentId: 'codex', sessionId: 's1' },
        agentAllowed: false,
        control: { kind: 'idle' },
        waiting: null,
        localUrl: null,
        ...(infoOverrides ?? {}),
      },
    }
  }

  const userNamed = makeTab('user-named', {
    lastUsedAt: 9_000,
    info: { name: 'keep', namedBy: 'user' },
  })
  const agentNamed = makeTab('agent-named', {
    lastUsedAt: 7_000,
    info: { name: 'build', namedBy: 'agent' },
  })
  const newerUnnamed = makeTab('unnamed-new', { lastUsedAt: 8_000 })
  const heldTab = makeTab('held', {
    lastUsedAt: 9_500,
    info: { control: { kind: 'you', since: 1 } },
  })
  const waitingTab = makeTab('waiting', { lastUsedAt: 9_600, activeWaiters: 1 })
  // Tier 1 exact name match beats newer unnamed; user-named, held, and waiting are excluded.
  assert.equal(
    selectReusableAgentTab(
      [userNamed, agentNamed, newerUnnamed, heldTab, waitingTab],
      '/repo',
      'build',
      now,
      'linux',
    )?.info.id,
    'agent-named',
  )
  // Tier 2 picks most recently used unnamed/agent-named when name doesn't match.
  assert.equal(
    selectReusableAgentTab(
      [userNamed, agentNamed, newerUnnamed, heldTab, waitingTab],
      '/repo',
      'other',
      now,
      'linux',
    )?.info.id,
    'unnamed-new',
  )
  // On Windows without confirmed completion, conservative reuse returns undefined.
  const winQuietOnly = makeTab('win-quiet', {
    commandCompleted: false,
    commandTypedAt: now - AGENT_TAB_IDLE_AFTER_MS - 10,
    lastOutputAt: now - AGENT_TAB_IDLE_AFTER_MS - 10,
  })
  assert.equal(selectReusableAgentTab([winQuietOnly], '/repo', null, now, 'win32'), undefined)
  assert.equal(
    selectReusableAgentTab([winQuietOnly], '/repo', null, now, 'linux')?.info.id,
    'win-quiet',
  )

  // Eviction priority: non-current session > exited > completed > oldest lastUsedAt.
  const otherSession = makeTab('other-sess', { session: 's2', lastUsedAt: 9_900 })
  const exitedCurrent = makeTab('exited-cur', {
    session: 's1',
    lastUsedAt: 9_800,
    info: { exitCode: 0 },
  })
  const oldCurrent = makeTab('old-cur', { session: 's1', lastUsedAt: 1_000 })
  const newCurrent = makeTab('new-cur', { session: 's1', lastUsedAt: 9_000 })
  const victims = selectEvictionVictims(
    [newCurrent, oldCurrent, exitedCurrent, otherSession, heldTab],
    3,
    's1',
    now,
    'linux',
  )
  assert.deepEqual(
    victims.map((v) => v.info.id),
    ['other-sess', 'exited-cur', 'old-cur'],
  )

  // 7. Cross-platform relative folder validation for terminal create.
  assert.equal(mod.parseCreateFolder(undefined), undefined)
  assert.equal(mod.parseCreateFolder(''), undefined)
  assert.equal(mod.parseCreateFolder('   '), undefined)
  assert.equal(mod.parseCreateFolder('.'), undefined)
  assert.equal(mod.parseCreateFolder('./'), undefined)
  assert.equal(mod.parseCreateFolder('.\\'), undefined)
  assert.equal(mod.parseCreateFolder('packages/api'), 'packages/api')
  assert.equal(mod.parseCreateFolder('packages\\api\\sub\\'), 'packages/api/sub')
  assert.equal(mod.parseCreateFolder('./packages//./api/'), 'packages/api')
  for (const bad of [
    '/etc',
    '\\Windows',
    '\\\\server\\share',
    'C:\\Repo\\sub',
    'c:sub',
    '../outside',
    'packages/../../outside',
    'packages\\..\\outside',
    'packages/\u0000bad',
    'packages/\u{E0001}tag',
    'a'.repeat(513),
    42,
  ]) {
    assert.throws(() => mod.parseCreateFolder(bad), { code: 'invalid_request' })
  }
}

if (import.meta.main) {
  const { build } = await import('vite')
  const root = path.resolve(import.meta.dirname, '../../..')
  const outDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-terminal-agent-'))
  try {
    await build({
      configFile: false,
      root,
      envDir: false,
      logLevel: 'silent',
      resolve: { alias: { '@shared': path.resolve(root, 'src/shared') } },
      ssr: { noExternal: true },
      build: {
        ssr: true,
        outDir,
        emptyOutDir: true,
        minify: false,
        rolldownOptions: {
          input: {
            'live-terminal-agent': path.join(import.meta.dirname, 'live-terminal-agent.ts'),
          },
          external: [/^node:/],
          output: { format: 'cjs', entryFileNames: '[name].cjs' },
        },
      },
    })
    const require = createRequire(import.meta.url)
    const mod = require(path.join(outDir, 'live-terminal-agent.cjs'))
    await verifyLiveTerminalAgent(mod)
    console.log('Live terminal agent helper checks passed.')
  } finally {
    await rm(outDir, { recursive: true, force: true })
  }
}
