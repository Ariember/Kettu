import { appendFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { zstdCompressSync } from 'node:zlib'
import { afterEach, describe, expect, it } from 'vitest'
import { hostKernel } from '../native-kernel'
import { eachLine, zstdSource } from './lines'
import type { FileCursor, ScanContext, UsageRow } from './model'
import {
  normalizeNativeUsageError,
  openNativeZstdStream,
  scanClaudeLogNative,
  scanCodexRolloutNative,
  type NativeCodexRolloutResult,
  type NativeUsageReaderHandle,
  type NativeUsageRecordsKernel,
} from './native-records'
import { claudeReader } from './readers/claude'
import { codexReader } from './readers/codex'
import { grokReader } from './readers/grok'
import { piReader } from './readers/pi'

const dirs: string[] = []

function tempDir(prefix = 'kettu-usage-native-'): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix))
  dirs.push(dir)
  return dir
}

function createContext(
  home: string,
  env: Record<string, string | undefined> = {},
  signal?: AbortSignal,
) {
  const rows: UsageRow[] = []
  const cursors = new Map<string, FileCursor>()
  const logs: { level: string; message: string }[] = []
  const controller = new AbortController()
  const ctx: ScanContext = {
    platform: process.platform,
    home,
    env,
    signal: signal ?? controller.signal,
    cursor: (id) => cursors.get(id) ?? null,
    commit: (batch, cursor) => {
      rows.push(...batch)
      cursors.set(cursor.id, cursor)
    },
    plan: () => {},
    done: () => {},
    log: (level, message) => {
      logs.push({ level, message })
    },
  }
  return { ctx, rows, cursors, logs, controller }
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

describe('native usage record readers', () => {
  it('fails loudly without JS fallback when native usage record bindings are absent', async () => {
    const emptyKernel = {} as unknown as NativeUsageRecordsKernel
    await expect(
      scanClaudeLogNative(
        { path: '/nonexistent.jsonl', agentId: 'claude-code' },
        undefined,
        emptyKernel,
      ),
    ).rejects.toThrow('The native host kernel does not expose usage record scanning')
    await expect(openNativeZstdStream('/nonexistent.zst', 1024, emptyKernel)).rejects.toThrow(
      'The native host kernel does not expose usage record scanning',
    )

    const enoent = normalizeNativeUsageError(
      new Error('USAGE_ERR:ENOENT:no such file or directory'),
    )
    expect((enoent as NodeJS.ErrnoException).code).toBe('ENOENT')
    expect(enoent.message).toBe('no such file or directory')
  })

  it('enforces zstd decompression limits, multi-frame streams, corrupt streams, and abort in zstdSource', async () => {
    const dir = tempDir()
    const frame1 = zstdCompressSync(Buffer.from('{"usage":1}\n', 'utf8'))
    const frame2 = zstdCompressSync(Buffer.from('{"usage":2}\n', 'utf8'))
    const multiFramePath = path.join(dir, 'multi.jsonl.zst')
    writeFileSync(multiFramePath, Buffer.concat([frame1, frame2]))

    const lines: string[] = []
    await eachLine(zstdSource(multiFramePath, 1024), 0, (text) => lines.push(text))
    expect(lines).toEqual(['{"usage":1}', '{"usage":2}'])

    // Exceeding the configured inflated byte cap fails with the expected error message.
    const bigPath = path.join(dir, 'big.jsonl.zst')
    writeFileSync(bigPath, zstdCompressSync(Buffer.alloc(8192, 0x61)))
    await expect(eachLine(zstdSource(bigPath, 1024), 0, () => {})).rejects.toThrow(
      'it inflates to more than 1024 bytes',
    )

    // Corrupt zstd stream fails cleanly without hanging.
    const corruptPath = path.join(dir, 'corrupt.jsonl.zst')
    writeFileSync(corruptPath, Buffer.from([0x28, 0xb5, 0x2f, 0xfd, 0xff, 0x00, 0x01]))
    await expect(eachLine(zstdSource(corruptPath, 1024), 0, () => {})).rejects.toThrow()

    // Pre-aborted signal rejects with the abort reason.
    const ac = new AbortController()
    ac.abort(new Error('zstd-aborted'))
    await expect(
      eachLine(zstdSource(multiFramePath, 1024), 0, () => {}, { signal: ac.signal }),
    ).rejects.toThrow('zstd-aborted')
  })

  it('scans Claude JSONL and zstd logs incrementally with dedup, corrupt/partial lines, and rewrite reset', async () => {
    const root = tempDir()
    const projDir = path.join(root, 'projects', 'demo')
    mkdirSync(projDir, { recursive: true })
    const logFile = path.join(projDir, 'session.jsonl')

    const m1Draft = JSON.stringify({
      type: 'assistant',
      timestamp: '2026-12-18T10:00:00.000Z',
      sessionId: 's-claude',
      cwd: '/repo/claude',
      message: {
        id: 'msg-1',
        model: 'anthropic/claude-sonnet-4-6-20260101 [1m]',
        stop_reason: null,
        usage: { input_tokens: 100, output_tokens: 20, cache_creation_input_tokens: 500 },
      },
    })
    const m1Final = JSON.stringify({
      type: 'assistant',
      timestamp: '2026-12-18T10:00:02.000Z',
      sessionId: 's-claude',
      cwd: '/repo/claude',
      message: {
        id: 'msg-1',
        model: 'anthropic/claude-sonnet-4-6-20260101 [1m]',
        stop_reason: 'end_turn',
        usage: {
          input_tokens: 100,
          output_tokens: 45,
          cache_creation_input_tokens: 500,
          cache_creation: { ephemeral_1h_input_tokens: 500 },
        },
      },
    })

    // First write includes corrupt line and incomplete trailing line (no newline).
    writeFileSync(logFile, `${m1Draft}\n{"usage":broken\n{"type":"assistant"`, 'utf8')
    const { ctx, rows, cursors } = createContext(root, { CLAUDE_CONFIG_DIR: root })
    expect(await claudeReader.scan(ctx)).toBe(true)
    expect(rows).toHaveLength(1)
    expect(rows[0]).toMatchObject({
      key: 'claude:msg-1',
      model: 'claude-sonnet-4-6',
      input: 100,
      output: 20,
      cacheWrite: 500,
      cacheWrite1h: 0,
    })
    const savedCursor = cursors.get(logFile)!
    expect(savedCursor.offset).toBe(Buffer.byteLength(`${m1Draft}\n{"usage":broken\n`))
    expect(savedCursor.tail).not.toBeNull()

    // Finish incomplete line + append final stopped record.
    rows.length = 0
    appendFileSync(logFile, `,"ignored":true}\n${m1Final}\n`, 'utf8')
    await claudeReader.scan(ctx)
    expect(rows).toHaveLength(1)
    expect(rows[0]).toMatchObject({
      key: 'claude:msg-1',
      output: 45,
      cacheWrite1h: 500,
    })

    // Native zstd Claude scan resumes in a single pass with matching offset and tail.
    const zstFile = path.join(root, 'claude.jsonl.zst')
    const part1 = `${m1Draft}\n`
    writeFileSync(zstFile, zstdCompressSync(Buffer.from(part1, 'utf8')))
    const r1 = await scanClaudeLogNative({ path: zstFile, agentId: 'claude-code' })
    expect(r1.rows).toHaveLength(1)
    writeFileSync(zstFile, zstdCompressSync(Buffer.from(`${part1}${m1Final}\n`, 'utf8')))
    const r2 = await scanClaudeLogNative({
      path: zstFile,
      agentId: 'claude-code',
      cursorOffset: r1.offset,
      ...(r1.tail !== null ? { cursorTail: r1.tail } : {}),
    })
    expect(r2.resumed).toBe(true)
    expect(r2.rows).toHaveLength(1)
    expect(r2.rows[0]?.cacheWrite1h).toBe(500)
  })

  it('scans Codex rollouts (.jsonl and .jsonl.zst) with v2 cursor resume, repeat dedup, compaction, unmodeled backfill, forks, and continuations', async () => {
    const root = tempDir()
    const sessionsDir = path.join(root, 'sessions', '2026', '12', '18')
    mkdirSync(sessionsDir, { recursive: true })

    const parentId = '11111111-1111-1111-1111-111111111111'
    const forkId = '22222222-2222-2222-2222-222222222222'
    const contPageId = '33333333-3333-3333-3333-333333333333'

    // 1. Parent rollout compressed as .jsonl.zst with unmodeled first turn + lane repeat + compaction.
    const parentFile = path.join(sessionsDir, `rollout-2026-12-18T10-00-00-${parentId}.jsonl.zst`)
    const parentPart1 =
      [
        JSON.stringify({
          timestamp: '2026-12-18T10:00:00.000000000Z',
          type: 'session_meta',
          payload: { id: parentId, cwd: '/repo/codex' },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:01.000000000Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            rate_limits: { limit_id: 'lane-a' },
            info: {
              total_token_usage: {
                input_tokens: 1000,
                cached_input_tokens: 200,
                output_tokens: 100,
              },
            },
          },
        }),
        // Duplicate rate-limit snapshot under another lane_id must be ignored.
        JSON.stringify({
          timestamp: '2026-12-18T10:00:01.500000000Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            rate_limits: { limit_id: 'lane-b' },
            info: {
              total_token_usage: {
                input_tokens: 1000,
                cached_input_tokens: 200,
                output_tokens: 100,
              },
            },
          },
        }),
      ].join('\n') + '\n'
    writeFileSync(parentFile, zstdCompressSync(Buffer.from(parentPart1, 'utf8')))

    const { ctx, rows } = createContext(root, { CODEX_HOME: root })
    expect(await codexReader.scan(ctx)).toBe(true)
    expect(rows).toHaveLength(1)
    expect(rows[0]).toMatchObject({
      key: `codex:${parentId}:1`,
      model: '',
      input: 800,
      cacheRead: 200,
      output: 100,
      cacheWrite1h: 0,
    })

    // 2. Append turn_context + remote compaction record + zero last_token_usage to parent .zst.
    const parentPart2 =
      [
        JSON.stringify({
          timestamp: '2026-12-18T10:00:02.000000000Z',
          type: 'turn_context',
          payload: { model: 'openai/gpt-5.4-2026-03-05' },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:03.000000000Z',
          type: 'token_usage_record',
          payload: {
            response_id: 'resp-compact-1',
            usage: { input_tokens: 300, cached_input_tokens: 50, output_tokens: 40 },
          },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:04.000000000Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            info: {
              total_token_usage: {
                input_tokens: 1000,
                cached_input_tokens: 200,
                output_tokens: 100,
              },
              last_token_usage: { input_tokens: 0, cached_input_tokens: 0, output_tokens: 0 },
            },
          },
        }),
      ].join('\n') + '\n'
    writeFileSync(parentFile, zstdCompressSync(Buffer.from(`${parentPart1}${parentPart2}`, 'utf8')))

    rows.length = 0
    await codexReader.scan(ctx)
    // Backfills unmodeled row 1 with gpt-5.4 + emits remote compaction row.
    expect(rows).toHaveLength(2)
    expect(rows[0]).toMatchObject({ key: `codex:${parentId}:1`, model: 'gpt-5.4' })
    expect(rows[1]).toMatchObject({
      key: 'codex:usage:resp-compact-1',
      model: 'gpt-5.4',
      input: 250,
      cacheRead: 50,
      output: 40,
    })

    // 3. Forked rollout replays parent's first event and adds one new turn after fork cutoff.
    const forkFile = path.join(sessionsDir, `rollout-2026-12-18T10-00-02-${forkId}.jsonl`)
    writeFileSync(
      forkFile,
      [
        JSON.stringify({
          timestamp: '2026-12-18T10:00:02.000000000Z',
          type: 'session_meta',
          payload: { id: forkId, forked_from_id: parentId, cwd: '/repo/codex' },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:02.000000001Z',
          type: 'turn_context',
          payload: { model: 'gpt-5.4' },
        }),
        // Replayed parent event -> must be excluded from fork rows.
        JSON.stringify({
          timestamp: '2026-12-18T10:00:02.000000002Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            info: {
              total_token_usage: {
                input_tokens: 1000,
                cached_input_tokens: 200,
                output_tokens: 100,
              },
            },
          },
        }),
        // New event unique to the fork -> must be counted.
        JSON.stringify({
          timestamp: '2026-12-18T10:00:05.000000000Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            info: {
              total_token_usage: {
                input_tokens: 1600,
                cached_input_tokens: 300,
                output_tokens: 250,
              },
              last_token_usage: { input_tokens: 600, cached_input_tokens: 100, output_tokens: 150 },
            },
          },
        }),
      ].join('\n') + '\n',
      'utf8',
    )

    // 4. Paginated continuation page of parentId with total_token_usage only (needs baseline).
    const contFile = path.join(
      sessionsDir,
      `rollout-2026-12-18T10-00-06-${parentId}_${contPageId}.jsonl`,
    )
    writeFileSync(
      contFile,
      [
        JSON.stringify({
          timestamp: '2026-12-18T10:00:06.000000000Z',
          type: 'session_meta',
          payload: { id: parentId, history_mode: 'paginated', cwd: '/repo/codex' },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:06.100000000Z',
          type: 'turn_context',
          payload: { model: 'gpt-5.4' },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:07.000000000Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            info: {
              total_token_usage: {
                input_tokens: 1500,
                cached_input_tokens: 250,
                output_tokens: 180,
              },
            },
          },
        }),
      ].join('\n') + '\n',
      'utf8',
    )

    rows.length = 0
    await codexReader.scan(ctx)
    const forkRows = rows.filter((r) => r.key.startsWith(`codex:${forkId}:`))
    const contRows = rows.filter((r) => r.key.startsWith(`codex:${contPageId}:`))
    expect(forkRows).toHaveLength(1)
    expect(forkRows[0]).toMatchObject({ input: 500, cacheRead: 100, output: 150 })
    // Continuation subtracts parent's highWater (1000 input, 200 cached, 100 output) -> delta 500/50/80.
    expect(contRows).toHaveLength(1)
    expect(contRows[0]).toMatchObject({ input: 450, cacheRead: 50, output: 80 })
  })

  it('scans Pi JSONL incrementally with model_change, confirmed cost, and Grok JSON sessions via Rust', async () => {
    const root = tempDir()

    // Pi session with incremental append across two scans.
    const piDir = path.join(root, 'pi-agent')
    const piSessDir = path.join(piDir, 'sessions', 'proj')
    mkdirSync(piSessDir, { recursive: true })
    const piFile = path.join(piSessDir, '2026-12-18_pi-sess.jsonl')
    writeFileSync(
      piFile,
      [
        JSON.stringify({ type: 'session', id: 'pi-s9', cwd: '/repo/pi' }),
        JSON.stringify({ type: 'model_change', modelId: 'claude-sonnet-4-6' }),
        JSON.stringify({ type: 'toolResult', content: 'x'.repeat(2048) }),
      ].join('\n') + '\n',
      'utf8',
    )

    const piScan = createContext(root, { PI_CODING_AGENT_DIR: piDir })
    expect(await piReader.scan(piScan.ctx)).toBe(true)
    expect(piScan.rows).toHaveLength(0)

    appendFileSync(
      piFile,
      JSON.stringify({
        type: 'message',
        id: 'm-pi-1',
        timestamp: '2026-12-18T10:00:05.000Z',
        message: {
          role: 'assistant',
          timestamp: Date.parse('2026-12-18T10:00:00.000Z'),
          durationMs: 5000,
          usage: {
            input: 400,
            output: 90,
            cacheRead: 50,
            cacheWrite: 10,
            cost: { total: 0, totalFromProvider: true },
          },
        },
      }) + '\n',
      'utf8',
    )
    await piReader.scan(piScan.ctx)
    expect(piScan.rows).toHaveLength(1)
    expect(piScan.rows[0]).toMatchObject({
      sessionId: 'pi-s9',
      project: '/repo/pi',
      model: 'claude-sonnet-4-6',
      input: 400,
      output: 90,
      cacheRead: 50,
      cacheWrite: 10,
      cacheWrite1h: 0,
      cost: 0,
    })

    // Grok session with percent-encoded Chinese file:// URI and plain Chinese path fallback.
    const grokHome = path.join(root, 'grok-home')
    const grokSess = path.join(grokHome, 'agent-host', 'sessions', 'g-sess')
    mkdirSync(grokSess, { recursive: true })
    const workspaceUri =
      process.platform === 'win32'
        ? 'file:///E:/%E4%B8%AD%E6%96%87/grok%20demo'
        : 'file:///%E4%B8%AD%E6%96%87/grok%20demo'
    writeFileSync(
      path.join(grokSess, 'meta.json'),
      JSON.stringify({ workspacePaths: [workspaceUri], updatedAt: '2026-12-18T12:00:00.000Z' }),
      'utf8',
    )
    writeFileSync(
      path.join(grokSess, 'usage.json'),
      JSON.stringify({
        modelUsage: {
          'grok-4': { inputTokens: 800, outputTokens: 200, cachedReadTokens: 300 },
        },
      }),
      'utf8',
    )

    const grokPlainSess = path.join(grokHome, 'agent-host', 'sessions', 'g-cn')
    mkdirSync(grokPlainSess, { recursive: true })
    writeFileSync(
      path.join(grokPlainSess, 'meta.json'),
      JSON.stringify({
        workspacePaths: ['中文工作区/项目A'],
        updatedAt: '2026-12-18T12:05:00.000Z',
      }),
      'utf8',
    )
    writeFileSync(
      path.join(grokPlainSess, 'usage.json'),
      JSON.stringify({
        turns: [{ turn: 1, model: 'grok-4', inputTokens: 200, outputTokens: 50 }],
      }),
      'utf8',
    )

    const grokScan = createContext(root, { GROK_HOME: grokHome })
    expect(await grokReader.scan(grokScan.ctx)).toBe(true)
    expect(grokScan.rows).toHaveLength(2)
    const uriRow = grokScan.rows.find((r) => r.key === 'grok:g-sess:0:grok-4')
    const cnRow = grokScan.rows.find((r) => r.key === 'grok:g-cn:1:grok-4')
    expect(uriRow).toMatchObject({
      key: 'grok:g-sess:0:grok-4',
      project: process.platform === 'win32' ? 'E:\\中文\\grok demo' : '/中文/grok demo',
      input: 500,
      cacheRead: 300,
      output: 200,
      cacheWrite1h: 0,
    })
    expect(cnRow).toMatchObject({
      key: 'grok:g-cn:1:grok-4',
      project: '中文工作区/项目A',
      input: 200,
      output: 50,
    })
  })

  it('rejects unknown Codex rollout statuses, repeated needs_baseline, and stray finishCodexReplay calls', async () => {
    const baseResult = (
      status: NativeCodexRolloutResult['status'],
      extra: Partial<NativeCodexRolloutResult> = {},
    ): NativeCodexRolloutResult => ({
      status,
      rows: [],
      size: 0,
      mtimeNs: '0',
      offset: 0,
      tail: null,
      stateJson: null,
      resumed: false,
      deferReason: null,
      deferDeps: null,
      threadId: null,
      historyBaseId: null,
      parentId: null,
      cutoff: null,
      ...extra,
    })

    const mockKernel = (
      scanImpl: NativeUsageReaderHandle['scanCodexRollout'],
      finishImpl: NativeUsageReaderHandle['finishCodexReplay'] = async () => baseResult('ok'),
      onCancel?: () => void,
    ): NativeUsageRecordsKernel => ({
      createUsageReader: () => ({
        cancel: () => onCancel?.(),
        scanClaudeLog: async () => {
          throw new Error('unused')
        },
        scanCodexRollout: scanImpl,
        finishCodexReplay: finishImpl,
        scanCodexTimeline: async () => {
          throw new Error('unused')
        },
        scanPiLog: async () => {
          throw new Error('unused')
        },
        scanAntigravityTranscript: async () => {
          throw new Error('unused')
        },
        scanGrokSession: async () => {
          throw new Error('unused')
        },
      }),
      openZstdStream: async () => {
        throw new Error('unused')
      },
    })

    const req = {
      path: '/fake/rollout.jsonl',
      agentId: 'codex',
      rolloutId: '11111111-1111-1111-1111-111111111111',
    }
    const deps = {
      resolveBaseline: async () => null,
      resolveParentSignatures: async () => [],
    }

    // Unknown status must reject explicitly rather than committing as ok.
    let cancelled = 0
    await expect(
      scanCodexRolloutNative(
        req,
        deps,
        undefined,
        mockKernel(
          async () => baseResult('mystery' as NativeCodexRolloutResult['status']),
          undefined,
          () => {
            cancelled += 1
          },
        ),
      ),
    ).rejects.toThrow('Unexpected Codex rollout scan status: mystery')
    expect(cancelled).toBe(1)

    // Repeated needs_baseline must reject explicitly rather than committing as ok.
    await expect(
      scanCodexRolloutNative(
        req,
        deps,
        undefined,
        mockKernel(async () => baseResult('needs_baseline')),
      ),
    ).rejects.toThrow('Codex rollout requested continuation baseline more than once')

    // Non-ok status from finishCodexReplay must reject explicitly.
    await expect(
      scanCodexRolloutNative(
        req,
        deps,
        undefined,
        mockKernel(
          async () =>
            baseResult('needs_replay', {
              parentId: '22222222-2222-2222-2222-222222222222',
              cutoff: '1766052002000000000',
            }),
          async () => baseResult('defer'),
        ),
      ),
    ).rejects.toThrow('Unexpected Codex replay finalization status: defer')

    // Abort while awaiting parentSignatures cancels the native reader and rethrows abort reason.
    const ac = new AbortController()
    let abortCancelled = 0
    await expect(
      scanCodexRolloutNative(
        req,
        {
          resolveBaseline: async () => null,
          resolveParentSignatures: async () => {
            ac.abort(new Error('replay-aborted'))
            return []
          },
        },
        ac.signal,
        mockKernel(
          async () =>
            baseResult('needs_replay', {
              parentId: '22222222-2222-2222-2222-222222222222',
              cutoff: '1766052002000000000',
            }),
          undefined,
          () => {
            abortCancelled += 1
          },
        ),
      ),
    ).rejects.toThrow('replay-aborted')
    expect(abortCancelled).toBe(1)

    // Calling finishCodexReplay directly on a real NativeUsageReader without pending state fails.
    const realReader = hostKernel().createUsageReader()
    await expect(realReader.finishCodexReplay([])).rejects.toThrow(
      'No pending Codex fork replay state',
    )
  })

  it('handles deferred, incremental, and unmodeled Codex fork replays inside Rust', async () => {
    const root = tempDir()
    const sessionsDir = path.join(root, 'sessions', '2026', '12', '18')
    mkdirSync(sessionsDir, { recursive: true })

    const parentId = '44444444-4444-4444-4444-444444444444'
    const forkId = '55555555-5555-5555-5555-555555555555'
    const forkFile = path.join(sessionsDir, `rollout-2026-12-18T10-00-02-${forkId}.jsonl`)
    const parentFile = path.join(sessionsDir, `rollout-2026-12-18T10-00-00-${parentId}.jsonl`)

    const replayTurn1 = JSON.stringify({
      timestamp: '2026-12-18T10:00:01.000000000Z',
      type: 'event_msg',
      payload: {
        type: 'token_count',
        info: {
          total_token_usage: { input_tokens: 1000, cached_input_tokens: 200, output_tokens: 100 },
        },
      },
    })
    const replayUsage = JSON.stringify({
      timestamp: '2026-12-18T10:00:01.200000000Z',
      type: 'token_usage_record',
      payload: {
        response_id: 'resp-parent-replayed',
        usage: { input_tokens: 200, cached_input_tokens: 0, output_tokens: 20 },
      },
    })
    const replayTurn2 = JSON.stringify({
      timestamp: '2026-12-18T10:00:01.500000000Z',
      type: 'event_msg',
      payload: {
        type: 'token_count',
        info: {
          total_token_usage: { input_tokens: 1000, cached_input_tokens: 200, output_tokens: 100 },
          last_token_usage: { input_tokens: 0, cached_input_tokens: 0, output_tokens: 0 },
        },
      },
    })

    // Scan 1: fork exists before parent -> defers without committing any rows or cursor.
    writeFileSync(
      forkFile,
      [
        JSON.stringify({
          timestamp: '2026-12-18T10:00:02.000000000Z',
          type: 'session_meta',
          payload: { id: forkId, forked_from_id: parentId, cwd: '/repo/codex' },
        }),
        replayTurn1,
      ].join('\n') + '\n',
      'utf8',
    )

    const { ctx, rows, cursors } = createContext(root, { CODEX_HOME: root })
    await codexReader.scan(ctx)
    expect(rows).toHaveLength(0)
    expect(cursors.has(path.basename(forkFile))).toBe(false)

    // Write parent up past cutoff, then Scan 2: fork's first replayed event matches -> 0 fork rows, replay stays open.
    writeFileSync(
      parentFile,
      [
        JSON.stringify({
          timestamp: '2026-12-18T10:00:00.000000000Z',
          type: 'session_meta',
          payload: { id: parentId, cwd: '/repo/codex' },
        }),
        replayTurn1,
        replayTurn2,
        JSON.stringify({
          timestamp: '2026-12-18T10:00:03.000000000Z',
          type: 'turn_context',
          payload: { model: 'gpt-5.4' },
        }),
      ].join('\n') + '\n',
      'utf8',
    )

    rows.length = 0
    await codexReader.scan(ctx)
    expect(rows.filter((r) => r.key.startsWith(`codex:${forkId}:`))).toHaveLength(0)
    const forkCursor1 = cursors.get(path.basename(forkFile))
    expect(forkCursor1).toBeDefined()
    expect(JSON.parse(forkCursor1!.state!).replay).toEqual({ open: true, pos: 1 })

    // Scan 3: append 2nd replayed event (with replayed compaction usage) + new unmodeled fork turn + new compaction usage.
    appendFileSync(
      forkFile,
      [
        replayUsage,
        replayTurn2,
        JSON.stringify({
          timestamp: '2026-12-18T10:00:04.000000000Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            info: {
              total_token_usage: {
                input_tokens: 1500,
                cached_input_tokens: 300,
                output_tokens: 220,
              },
              last_token_usage: { input_tokens: 500, cached_input_tokens: 100, output_tokens: 120 },
            },
          },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:04.200000000Z',
          type: 'token_usage_record',
          payload: {
            response_id: 'resp-fork-only',
            usage: { input_tokens: 120, cached_input_tokens: 20, output_tokens: 10 },
          },
        }),
        JSON.stringify({
          timestamp: '2026-12-18T10:00:04.500000000Z',
          type: 'event_msg',
          payload: {
            type: 'token_count',
            info: {
              total_token_usage: {
                input_tokens: 1500,
                cached_input_tokens: 300,
                output_tokens: 220,
              },
              last_token_usage: { input_tokens: 0, cached_input_tokens: 0, output_tokens: 0 },
            },
          },
        }),
      ].join('\n') + '\n',
      'utf8',
    )

    rows.length = 0
    await codexReader.scan(ctx)
    expect(rows.find((r) => r.key === 'codex:usage:resp-parent-replayed')).toBeUndefined()
    expect(rows).toHaveLength(2)
    expect(rows[0]).toMatchObject({
      key: `codex:${forkId}:2`,
      model: '',
      input: 400,
      cacheRead: 100,
      output: 120,
      cacheWrite1h: 0,
    })
    expect(rows[1]).toMatchObject({
      key: 'codex:usage:resp-fork-only',
      model: '',
      input: 100,
      cacheRead: 20,
      output: 10,
      cacheWrite1h: 0,
    })
    expect(JSON.parse(cursors.get(path.basename(forkFile))!.state!).replay).toEqual({
      open: false,
      pos: 2,
    })

    // Scan 4: turn_context arrives -> normal Rust path backfills both unmodeled fork rows.
    appendFileSync(
      forkFile,
      JSON.stringify({
        timestamp: '2026-12-18T10:00:05.000000000Z',
        type: 'turn_context',
        payload: { model: 'gpt-5.4' },
      }) + '\n',
      'utf8',
    )
    rows.length = 0
    await codexReader.scan(ctx)
    expect(rows).toHaveLength(2)
    expect(rows[0]).toMatchObject({ key: `codex:${forkId}:2`, model: 'gpt-5.4' })
    expect(rows[1]).toMatchObject({ key: 'codex:usage:resp-fork-only', model: 'gpt-5.4' })
  })
})
