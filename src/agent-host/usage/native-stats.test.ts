import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { afterEach, describe, expect, it } from 'vitest'
import { SCHEMA_VERSION, UsageDb } from './db'
import { canonicalLocationKey, deduplicateReaderLocations } from './locations'
import { estimateRowCost, normalizeModel, priceFor } from './model'
import {
  aggregateTotalsNative,
  canonicalLocationKeyNative,
  computeDedupeDiffNative,
  discoverAntigravityDescendantsNative,
  discoverClaudeLogsNative,
  mergeProjectsNative,
  openUsageDbNative,
  priceForNative,
  resolveSourcesNative,
  type NativeUsageStatsKernel,
} from './native-stats'
import { readAntigravitySessionUsage } from './readers/antigravity'
import { buildTurnUsage, repriceTurnUsage } from './record'
import { keepsNewer } from './rows'

const dirs: string[] = []

function tempDir(prefix = 'kettu-usage-stats-'): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix))
  dirs.push(dir)
  return dir
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

describe('native usage statistics bridge', () => {
  it('fails loudly without JS fallback when native usage statistics bindings are absent', async () => {
    const emptyKernel = {} as unknown as NativeUsageStatsKernel
    expect(() => priceForNative('claude-sonnet-4-6', emptyKernel)).toThrow(
      'The native host kernel does not expose usage statistics operations',
    )
    expect(() => openUsageDbNative('/tmp/usage.db', Date.now(), emptyKernel)).toThrow(
      'The native host kernel does not expose usage statistics operations',
    )
    await expect(
      canonicalLocationKeyNative('/tmp/logs', '/tmp', 'darwin', emptyKernel),
    ).rejects.toThrow('The native host kernel does not expose usage statistics operations')
  })

  it('prices variants, reported costs, unpriced models, and reprices turns preserving references', () => {
    expect(normalizeModel('openai/gpt-6.3-astra/persistent')).toBe('gpt-6.3-astra')
    expect(priceFor('gpt-6-3-astra-persistent')).toEqual(priceFor('gpt-6.3-astra'))
    expect(priceFor('unknown-private-model-999')).toBeNull()

    const reported = estimateRowCost({
      model: 'unknown-private-model-999',
      input: 1000,
      output: 200,
      reasoning: null,
      cacheRead: 0,
      cacheWrite: 0,
      cacheWrite1h: 0,
      cost: 0.123,
    })
    expect(reported).toEqual({ costUsd: 0.123, fromPriceList: false })

    const unpriced = estimateRowCost({
      model: 'unknown-private-model-999',
      input: 1000,
      output: 200,
      reasoning: null,
      cacheRead: 0,
      cacheWrite: 0,
      cacheWrite1h: 0,
      cost: null,
    })
    expect(unpriced).toEqual({ costUsd: null, fromPriceList: false })

    const built = buildTurnUsage([
      {
        model: 'claude-sonnet-4-6',
        input: 1000,
        output: 200,
        reasoning: null,
        cacheRead: 500,
        cacheWrite: 0,
        cacheWrite1h: 0,
        cost: null,
      },
    ])
    expect(built).not.toBeNull()
    expect(built!.costUsd).toBeGreaterThan(0)
    expect(repriceTurnUsage(built!)).toBe(built!)

    expect(
      keepsNewer(
        {
          key: 'k',
          source: 'log',
          agentId: 'antigravity',
          sessionId: 's',
          project: null,
          model: 'model_placeholder_m532',
          at: 1000,
          input: 100,
          output: 50,
          reasoning: null,
          cacheRead: 0,
          cacheWrite: 0,
          cacheWrite1h: 0,
          turn: 0,
          cost: null,
        },
        {
          key: 'k',
          source: 'log',
          agentId: 'antigravity',
          sessionId: 's',
          project: null,
          model: 'gemini-4-neon',
          at: 1000,
          input: 100,
          output: 50,
          reasoning: null,
          cacheRead: 0,
          cacheWrite: 0,
          cacheWrite1h: 0,
          turn: 0,
          cost: null,
        },
      ),
    ).toBe(true)
  })

  it('canonicalizes and deduplicates cross-instance log locations across platforms', async () => {
    const key1 = await canonicalLocationKey(
      '\\\\?\\C:\\Users\\Alice\\.claude\\projects\\',
      'C:\\Users\\Alice',
      'win32',
    )
    const key2 = await canonicalLocationKey(
      'c:/users/alice/.CLAUDE/projects',
      'C:\\Users\\Alice',
      'win32',
    )
    expect(key1).toBe(key2)

    const custom = await deduplicateReaderLocations(
      [
        { agentId: 'claude-code', locations: ['/real/a'] },
        { agentId: 'claude-code~dup', locations: ['/link/a'] },
        { agentId: 'codex', locations: ['/link/a'] },
      ],
      '/',
      'darwin',
      async (value) => (value === '/link/a' ? '/real/a' : value),
    )
    expect(custom.sharedWith.get('claude-code~dup')).toBe('claude-code')
    expect(custom.sharedWith.get('codex')).toBeUndefined()
  })

  it('resolves ownership attribution, dedupe diffs, project merges, and totals in Rust', () => {
    const sources = resolveSourcesNative({
      scope: 'computer',
      fromComputer: true,
      disabledLogAgents: ['claude-code'],
      sharedWith: new Map([['claude-code~extra', 'claude-code~work']]),
      logs: new Map([
        ['claude-code', { found: null }],
        ['claude-code~work', { found: true }],
        ['antigravity', { found: true }],
      ]),
      stats: [
        { agentId: 'claude-code~work', source: 'log', rows: 1, first: 0, last: 900_000 },
        { agentId: 'claude-code~extra', source: 'kettu', rows: 1, first: 0, last: 900_000 },
        { agentId: 'antigravity~work', source: 'log', rows: 2, first: 0, last: 900_000 },
      ],
      baseReaders: ['claude-code', 'antigravity'],
      dynamicBaseReaders: ['claude-code'],
    })
    expect(sources['claude-code']).toBe('kettu')
    expect(sources['claude-code~work']).toBe('log')
    expect(sources['claude-code~extra']).toBe('log')
    expect(sources['antigravity~work']).toBe('log')

    const diff = computeDedupeDiffNative({
      activeReaders: ['claude-code', 'claude-code~work'],
      prevSharedWith: new Map([['claude-code~work', 'claude-code']]),
      nextSharedWith: new Map(),
      prevCanonicalKeys: new Map([
        ['claude-code', ['/a']],
        ['claude-code~work', ['/a']],
      ]),
      nextCanonicalKeys: new Map([['claude-code~work', ['/a']]]),
      stats: [],
    })
    expect(diff.unshared).toEqual(['claude-code~work'])
    expect(diff.pendingFullScanAdd).toEqual(['claude-code~work'])
    expect(diff.pendingFullScanRemove).toEqual(['claude-code'])
    expect(diff.sharedChanged).toBe(true)

    const merged = mergeProjectsNative([
      {
        agentId: 'claude-code',
        project: '/repo',
        scratch: false,
        input: 100,
        output: 50,
        reasoning: 0,
        cacheRead: 200,
        cacheWrite: 0,
        requests: 1,
        turns: 1,
        cost: null,
        unpricedTokens: 350,
        cacheSaved: 0.1,
      },
      {
        agentId: 'claude-code',
        project: '/repo',
        scratch: false,
        input: 200,
        output: 100,
        reasoning: 0,
        cacheRead: 300,
        cacheWrite: 0,
        requests: 2,
        turns: 1,
        cost: 0.25,
        unpricedTokens: 0,
        cacheSaved: 0.2,
      },
    ])
    expect(merged).toHaveLength(1)
    expect(merged[0]).toMatchObject({
      input: 300,
      output: 150,
      cacheRead: 500,
      requests: 3,
      turns: 2,
      cost: 0.25,
      unpricedTokens: 350,
    })
    expect(merged[0]!.cacheSaved).toBeCloseTo(0.3, 10)

    const total = aggregateTotalsNative([
      {
        agentId: 'claude-code',
        input: 100,
        output: 50,
        reasoning: 0,
        cacheRead: 25,
        cacheWrite: 0,
        requests: 1,
        turns: 1,
        cost: null,
        unpricedTokens: 175,
        cacheSaved: 0,
      },
      {
        agentId: 'codex',
        input: 200,
        output: 100,
        reasoning: 0,
        cacheRead: 0,
        cacheWrite: 0,
        requests: 2,
        turns: 0,
        cost: 0.4,
        unpricedTokens: 0,
        cacheSaved: 0.05,
      },
    ])
    expect(total).toMatchObject({
      total: 475,
      byAgent: { 'claude-code': 175, codex: 300 },
      requests: 3,
      turns: 1,
      cost: 0.4,
      unpricedTokens: 175,
      cacheSaved: 0.05,
    })
  })

  it('recovers corrupt usage databases and rejects newer schema versions cleanly', () => {
    const root = tempDir('kettu-usage-recover-')
    const corruptFile = path.join(root, 'corrupt.db')
    const backup = `${corruptFile}.corrupt-2026-12-20T08-30-00-000Z`
    writeFileSync(backup, 'earlier backup')
    writeFileSync(`${backup}-1-wal`, 'earlier sidecar')
    writeFileSync(corruptFile, 'not a sqlite file at all', 'utf8')
    const logs: { level: string; message: string }[] = []
    const recovered = UsageDb.open(
      corruptFile,
      (level, message) => logs.push({ level, message }),
      () => Date.UTC(2026, 11, 20, 8, 30, 0),
    )
    try {
      expect(recovered.open).toBe(true)
      expect(recovered.status).toBe('recovered')
      expect(readFileSync(backup, 'utf8')).toBe('earlier backup')
      expect(readFileSync(`${backup}-1-wal`, 'utf8')).toBe('earlier sidecar')
      expect(readFileSync(`${backup}-2`, 'utf8')).toBe('not a sqlite file at all')
      expect(logs.some((l) => l.level === 'error' && l.message.includes('corrupt.db'))).toBe(true)
    } finally {
      recovered.close()
    }

    const newerFile = path.join(root, 'newer.db')
    const raw = new DatabaseSync(newerFile)
    raw.exec(`PRAGMA user_version = ${SCHEMA_VERSION + 2}`)
    raw.close()
    const newerLogs: { level: string; message: string }[] = []
    const newer = UsageDb.open(newerFile, (level, message) => newerLogs.push({ level, message }))
    try {
      expect(newer.open).toBe(false)
      expect(newer.status).toBe('newer')
      expect(newerLogs.some((l) => l.level === 'warn' && l.message.includes('newer.db'))).toBe(true)
    } finally {
      newer.close()
    }
  })

  it('applies custom keys to actual SQLite and transcript steps before aggregating costs', async () => {
    const home = tempDir()
    const sessionId = '55555555-3333-4444-5555-666666666666'
    const root = path.join(home, '.gemini', 'antigravity-cli')
    const logs = path.join(root, 'brain', sessionId, '.system_generated', 'logs')
    mkdirSync(logs, { recursive: true })
    const makeRow = (step_index: number, input_tokens: number) =>
      JSON.stringify({
        step_index,
        input_tokens,
        output_tokens: 0,
        response_model: 'gemini-4-neon',
      })
    writeFileSync(
      path.join(logs, 'transcript.jsonl'),
      [makeRow(2, 3), makeRow(3, 7), ''].join('\n'),
    )
    const opts = {
      agentId: 'antigravity' as const,
      home,
      sessionId,
      project: '/test',
      keyOf: (id: string, index: number) => `row:${id}:${Math.min(index, 2)}`,
    }
    const transcript = await readAntigravitySessionUsage(opts)
    expect(transcript?.kind).toBe('transcript')
    expect(transcript?.rows).toHaveLength(1)
    expect(transcript?.rows[0]).toMatchObject({
      key: `row:${sessionId}:2`,
      model: 'gemini-4-neon',
      input: 7,
    })
    expect(transcript?.totals?.total).toBe(7)
    const keyError = new Error('could not build key')
    const badKey = {
      ...opts,
      keyOf: () => {
        throw keyError
      },
    }
    await expect(readAntigravitySessionUsage(badKey)).rejects.toBe(keyError)

    const conversations = path.join(root, 'conversations')
    mkdirSync(conversations, { recursive: true })
    const db = new DatabaseSync(path.join(conversations, `${sessionId}.db`))
    try {
      db.exec(`CREATE TABLE steps(idx INTEGER PRIMARY KEY, metadata BLOB);
               INSERT INTO steps VALUES (2, X'4A021003'), (3, X'4A021009');`)
    } finally {
      db.close()
    }
    const sqlite = await readAntigravitySessionUsage(opts)
    expect(sqlite?.kind).toBe('db')
    expect(sqlite?.rows).toHaveLength(1)
    expect(sqlite?.rows[0]).toMatchObject({ key: `row:${sessionId}:2`, input: 9 })
    expect(sqlite?.totals?.total).toBe(9)
    // A key error must not cause a reread of the differently priced transcript.
    let calls = 0
    await expect(
      readAntigravitySessionUsage({
        ...opts,
        keyOf: () => {
          calls++
          throw keyError
        },
      }),
    ).rejects.toBe(keyError)
    expect(calls).toBe(1)
  })

  it('discovers Claude logs and Antigravity nested descendants via Rust', async () => {
    const root = tempDir('kettu-usage-disc-')
    const wfDir = path.join(root, 'projects', 'proj-a', 'sess-1', 'subagents', 'workflows', 'wf-1')
    mkdirSync(wfDir, { recursive: true })
    const logFile = path.join(wfDir, 'child.jsonl')
    writeFileSync(logFile, '{"usage":true}\n', 'utf8')

    const claudeDisc = await discoverClaudeLogsNative(
      [path.join(root, 'projects')],
      process.platform,
    )
    expect(claudeDisc.foundAny).toBe(true)
    expect(claudeDisc.files.map((f) => f.path)).toEqual([logFile])

    // Seed Antigravity conversation_summaries.db with parent -> child -> grandchild.
    const summariesDir = path.join(root, '.gemini', 'antigravity-cli')
    mkdirSync(summariesDir, { recursive: true })
    const summaryDb = new DatabaseSync(path.join(summariesDir, 'conversation_summaries.db'))
    try {
      summaryDb.exec(`
        CREATE TABLE conversation_summaries (
          conversation_id TEXT PRIMARY KEY,
          parent_conversation_id TEXT,
          app_data_dir TEXT,
          workspace_uris TEXT
        );
        INSERT INTO conversation_summaries VALUES
          ('parent-1', '', 'antigravity-cli', '["/repo/demo"]'),
          ('child-1', 'parent-1', 'antigravity-cli', ''),
          ('grandchild-1', 'child-1', 'antigravity-cli', '');
      `)
    } finally {
      summaryDb.close()
    }

    const desc = await discoverAntigravityDescendantsNative({
      home: root,
      platform: process.platform,
      excludeSessionIds: ['parent-1'],
      parentSessionIds: ['parent-1'],
      includeDescendants: true,
    })
    expect(desc.descendants.map((d) => d.normId).sort()).toEqual(['child-1', 'grandchild-1'])
  })
})
