// End-to-end process and replica state-machine verification for `node native/desktop/preview/run.mjs`.
// Run from repository root: `node native/desktop/preview/verify.mjs`

import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, readdirSync, rmSync } from 'node:fs'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { mock } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath, pathToFileURL, URL } from 'node:url'
import { testKernelDefines } from '../../host-kernel/build.mjs'
import { verifyLiveAgents } from './live-agents.test.mjs'
import { verifyLiveClient } from './live-client.test.mjs'
import { verifyLiveAccount } from './live-account.test.mjs'
import { verifyLiveAttachments } from './live-attachments.test.mjs'
import { verifyLiveFiles } from './live-files.test.mjs'
import { verifyLiveGit } from './live-git.test.mjs'
import { verifyLiveOptions } from './live-options.test.mjs'
import { verifyLivePanels } from './live-panels.test.mjs'
import { verifyLivePermissions } from './live-permissions.test.mjs'
import { verifyLiveProjects } from './live-projects.test.mjs'
import { verifyLiveSearch } from './live-search.test.mjs'
import { verifyLiveSessions } from './live-sessions.test.mjs'
import { verifyLiveSettings } from './live-settings.test.mjs'
import { verifyLiveTerminal } from './live-terminal.test.mjs'
import { verifyLiveUsage } from './live-usage.test.mjs'
import { verifyStreamAppendProtocol } from './protocol.test.mjs'
import { verifyReplicaStreamAppend } from './replica.test.mjs'
import { verifyReviewEntries } from './review-entries.test.mjs'
import { withHostModules } from './host-import.mjs'
import { verifySettingsSuites } from './verify-settings.mjs'

const previewDir = fileURLToPath(new URL('.', import.meta.url))
const repoRoot = path.resolve(previewDir, '../../..')
process.chdir(repoRoot)
const PREVIEW_OUT_SUBDIR_RE = /^desktop-preview(?:-[a-z0-9][a-z0-9-]{0,24})?$/
const verifyOutSubdir = 'desktop-preview-verify'
assert.match(verifyOutSubdir, PREVIEW_OUT_SUBDIR_RE)
const outBundleDir = path.join(repoRoot, 'out', verifyOutSubdir)
const runScript = path.join('native', 'desktop', 'preview', 'run.mjs')

const ENV_CANARY = 'preview_env_secret_canary_8472'
const PROMPT_CANARY = 'preview_untrusted_prompt_canary_3194'

async function verifyDesktopDependencies() {
  const pkg = JSON.parse(await fs.readFile(path.join(repoRoot, 'package.json'), 'utf8'))
  for (const section of ['dependencies', 'devDependencies', 'optionalDependencies']) {
    for (const name of Object.keys(pkg[section] ?? {})) {
      assert.doesNotMatch(name, /^(?:electron(?:-|$)|@electron(?:-toolkit)?\/)/)
    }
  }
  for (const script of Object.values(pkg.scripts)) {
    assert.doesNotMatch(script, /\belectron(?:-vite|-builder)?\b|\binstall-electron\b/i)
  }
}

function applyThreadFrame(previous, frame) {
  assert.ok(
    Number.isInteger(frame.from) && frame.from >= 0 && frame.from <= previous.length,
    `Invalid frame.from=${frame.from} for previous length=${previous.length}`,
  )
  assert.ok(Array.isArray(frame.queue), 'Every thread frame must carry queue array')
  assert.equal(typeof frame.paused, 'boolean', 'Every thread frame must carry paused boolean')
  for (const item of frame.queue) {
    assert.equal(typeof item.entry, 'string')
    assert.equal(typeof item.text, 'string')
  }
  return [...previous.slice(0, frame.from), ...frame.messages]
}

async function verifyProcessEndToEnd() {
  // 1. Cold start in isolated `out/desktop-preview-verify` so concurrent `--test-host` is untouched.
  rmSync(outBundleDir, { recursive: true, force: true })
  assert.equal(
    existsSync(outBundleDir),
    false,
    'Expected cold start with no prebuilt verify bundle',
  )

  const sandboxTmp = mkdtempSync(path.join(os.tmpdir(), 'kettu-preview-verify-tmp-'))
  const rawStdoutLines = []
  const frames = []
  const clientThreads = new Map()
  const frameStats = new Map()
  let stderrText = ''
  const waiters = new Set()

  const notifyWaiters = () => {
    for (const waiter of [...waiters]) {
      if (waiter.predicate()) {
        waiters.delete(waiter)
        waiter.resolve()
      }
    }
  }

  const waitFor = (predicate, label, timeoutMs = 30_000) => {
    if (predicate()) return Promise.resolve()
    return new Promise((resolve, reject) => {
      const waiter = {
        predicate,
        resolve: () => {
          globalThis.clearTimeout(timer)
          resolve()
        },
      }
      const timer = globalThis.setTimeout(() => {
        waiters.delete(waiter)
        reject(new Error(`Timed out waiting for: ${label}`))
      }, timeoutMs)
      waiters.add(waiter)
    })
  }

  let child = null
  try {
    child = spawn(process.execPath, [runScript], {
      cwd: repoRoot,
      env: {
        ...process.env,
        KETTU_PREVIEW_OUT_SUBDIR: verifyOutSubdir,
        TEMP: sandboxTmp,
        TMP: sandboxTmp,
        TMPDIR: sandboxTmp,
        FAKE_AGENT_DELAY_SCALE: '0.25',
        PREVIEW_CANARY_SECRET: ENV_CANARY,
      },
      stdio: ['pipe', 'pipe', 'pipe'],
    })

    child.stderr.setEncoding('utf8')
    child.stderr.on('data', (chunk) => {
      stderrText += chunk
    })

    const rl = createInterface({ input: child.stdout, crlfDelay: Infinity })
    rl.on('line', (line) => {
      rawStdoutLines.push(line)
      const parsed = JSON.parse(line)
      assert.equal(parsed.v, 1, 'Every stdout frame must carry v: 1')
      frames.push(parsed)
      if (parsed.op === 'thread') {
        const prev = clientThreads.get(parsed.id)?.messages ?? []
        const messages = applyThreadFrame(prev, parsed)
        clientThreads.set(parsed.id, {
          messages,
          info: parsed.info,
          running: parsed.running,
          more: parsed.more,
          queue: parsed.queue,
          paused: parsed.paused,
        })
        const stat = frameStats.get(parsed.id) ?? { total: 0, incremental: 0, queueOnly: 0 }
        stat.total += 1
        if (parsed.from > 0) stat.incremental += 1
        if (parsed.from === prev.length && parsed.messages.length === 0) stat.queueOnly += 1
        frameStats.set(parsed.id, stat)
      }
      notifyWaiters()
    })

    const send = (obj) => {
      child.stdin.write(JSON.stringify(obj) + '\n')
    }

    // Wait for cold Vite build + in-process host startup `ready`.
    await waitFor(() => frames.length >= 1, 'initial ready frame', 45_000)
    assert.deepEqual(frames[0], { v: 1, op: 'ready' })
    assert.equal(
      existsSync(path.join(outBundleDir, 'test-host.cjs')),
      true,
      'Cold start must emit bundle into out/desktop-preview-verify/',
    )
    const activeTmpEntries = readdirSync(sandboxTmp)
    assert.ok(
      activeTmpEntries.some((name) => name.startsWith('kettu-gpui-preview-')),
      'Running test-host must use the isolated temporary directory',
    )

    // 2. Protocol validation & non-leaking fixed error categories (including queue token & unqueue entry).
    child.stdin.write(`{not valid json ${PROMPT_CANARY}\n`)
    send({ v: 1, op: 'prompt', id: 0, text: PROMPT_CANARY, path: 'C:/Windows/System32' })
    send({ v: 1, op: 'cancel', id: 99 })
    send({ v: 1, op: 'sendnow', id: 99, entry: 'missing-sendnow' })
    send({ v: 1, op: 'resume', id: 99 })
    send({ v: 1, op: 'queue', id: 0, text: '   ', now: false, token: 7001 })
    send({
      v: 1,
      op: 'queue',
      id: 0,
      text: PROMPT_CANARY,
      now: false,
      token: 7002,
      cwd: 'C:/Windows',
    })
    send({ v: 1, op: 'unqueue', id: 99, entry: 'unstarted-entry-99' })
    send({
      v: 1,
      op: 'watch',
      id: 7,
      text: null,
      entry: null,
      allow: null,
      now: null,
      token: null,
    })

    await waitFor(
      () =>
        frames.some(
          (f) => f.op === 'error' && f.error === 'invalid_json' && f.token === undefined,
        ) &&
        frames.some(
          (f) =>
            f.op === 'error' &&
            f.id === 0 &&
            f.error === 'unexpected_field' &&
            f.token === undefined,
        ) &&
        frames.some(
          (f) =>
            f.op === 'error' &&
            f.id === 99 &&
            f.error === 'session_not_started' &&
            f.token === undefined &&
            f.entry === undefined,
        ) &&
        frames.some(
          (f) => f.op === 'error' && f.id === 0 && f.error === 'empty_text' && f.token === 7001,
        ) &&
        frames.some(
          (f) =>
            f.op === 'error' && f.id === 0 && f.error === 'unexpected_field' && f.token === 7002,
        ) &&
        frames.some(
          (f) =>
            f.op === 'error' &&
            f.id === 99 &&
            f.error === 'session_not_started' &&
            f.entry === 'unstarted-entry-99' &&
            f.token === undefined,
        ) &&
        clientThreads.get(7)?.messages.length === 0 &&
        Array.isArray(clientThreads.get(7)?.queue) &&
        clientThreads.get(7)?.queue.length === 0 &&
        clientThreads.get(7)?.paused === false,
      'validation error frames, queue token / unqueue entry errors, and null-field watch compatibility',
    )
    assert.equal(
      frames.some((f) => f.op === 'queued' && (f.token === 7001 || f.token === 7002)),
      false,
      'Pre-acceptance queue errors must never emit op:queued',
    )

    // 3. Streaming + incremental frames + mid-stream cancellation (`/long-stream` + `cancel`).
    send({ v: 1, op: 'prompt', id: 0, text: '/long-stream --size 120k --rate 120' })
    await waitFor(() => {
      const state = clientThreads.get(0)
      const stats = frameStats.get(0)
      const assistant = state?.messages.find((m) => m.kind === 'assistant')
      return (
        state?.running === true &&
        (stats?.incremental ?? 0) >= 3 &&
        typeof assistant?.text === 'string' &&
        assistant.text.length >= 2_000
      )
    }, 'id=0 incremental streaming before cancel')
    assert.deepEqual(clientThreads.get(0).queue, [])
    assert.equal(clientThreads.get(0).paused, false)
    const info = clientThreads.get(0).info
    assert.ok(Number.isSafeInteger(info.createdAt) && info.createdAt > 0)
    assert.ok(info.updatedAt >= info.createdAt)
    assert.equal(info.model, 'Fake Balanced')
    assert.equal(info.effort, 'Medium')
    assert.equal(info.mode, 'Ask')

    send({ v: 1, op: 'context', id: 0 })
    await waitFor(
      () => frames.some((f) => f.op === 'context' && f.id === 0 && f.failed),
      'context report skipped during a turn',
    )
    assert.equal(clientThreads.get(0).running, true)
    send({ v: 1, op: 'cancel', id: 0 })
    await waitFor(() => clientThreads.get(0)?.running === false, 'id=0 cancelled turn completion')
    const cancelledLen = clientThreads.get(0).messages.find((m) => m.kind === 'assistant')
      .text.length
    assert.ok(
      cancelledLen >= 2_000 && cancelledLen < 120 * 1024,
      `Expected partial streamed markdown after cancel, got ${cancelledLen} chars`,
    )

    // 4. Parallel & dual approvals (`/parallel-permissions` + `/approvals`).
    send({ v: 1, op: 'prompt', id: 1, text: '/parallel-permissions' })
    await waitFor(() => {
      const msgs = clientThreads.get(1)?.messages ?? []
      return msgs.filter((m) => m.kind === 'permission' && m.approved === null).length === 3
    }, 'id=1 three pending parallel permissions')

    const pendingPerms = clientThreads
      .get(1)
      .messages.filter((m) => m.kind === 'permission' && m.approved === null)
    for (const permission of pendingPerms) {
      assert.ok(permission.request?.length)
      assert.ok(['safe', 'risky', 'destructive'].includes(permission.risk))
      assert.deepEqual(permission.options, [
        { id: 'allow-once', name: 'Allow once', kind: 'allow_once' },
        { id: 'allow-always', name: 'Always allow', kind: 'allow_always' },
        { id: 'reject-once', name: 'Reject', kind: 'reject_once' },
      ])
    }
    const choose = (card, option) => ({
      v: 1,
      op: 'choose',
      id: 1,
      entry: card.entry,
      request: card.request,
      option,
    })
    const stale = choose(pendingPerms[0], 'allow-always')
    send({ ...stale, entry: PROMPT_CANARY })
    send({ ...stale, request: pendingPerms[1].request })
    send({ ...stale, option: PROMPT_CANARY })
    const failed = (error) =>
      frames.some(
        (frame) =>
          frame.op === 'error' &&
          frame.id === 1 &&
          frame.entry === stale.entry &&
          frame.error === error,
      )
    await waitFor(
      () =>
        failed('permission_request_mismatch') &&
        failed('permission_option_missing') &&
        frames.some(
          (f) =>
            f.id === 1 &&
            f.op === 'error' &&
            f.error === 'permission_not_pending' &&
            f.entry === undefined,
        ),
      'stale requests and unknown options refused',
    )
    assert.equal(clientThreads.get(1).messages.find((m) => m.entry === stale.entry).approved, null)
    send({ v: 1, op: 'permission', id: 1, entry: pendingPerms[0].entry, allow: true })
    send({ v: 1, op: 'permission', id: 1, entry: pendingPerms[1].entry, allow: false })
    send({ v: 1, op: 'permission', id: 1, entry: pendingPerms[2].entry, allow: true })

    await waitFor(
      () => clientThreads.get(1)?.running === false,
      'id=1 parallel-permissions turn end',
    )
    const resolvedPerms = clientThreads.get(1).messages.filter((m) => m.kind === 'permission')
    assert.deepEqual(
      resolvedPerms.map((p) => p.approved),
      [true, false, true],
    )
    assert.deepEqual(
      resolvedPerms.map((p) => p.result),
      ['allow_once', 'reject_once', 'allow_once'],
    )
    assert.ok(resolvedPerms.every((p) => p.request === undefined && p.options === undefined))
    send(stale)
    await waitFor(() => failed('permission_not_pending'), 'resolved permissions cannot be replayed')
    const permSummary = clientThreads.get(1).messages.at(-1)
    assert.equal(permSummary?.kind, 'assistant')
    assert.match(permSummary.text, /`allow-once`, `reject-once`, `allow-once`/)

    const beforeApprovalsCount = clientThreads.get(1).messages.length
    send({ v: 1, op: 'prompt', id: 1, text: '/approvals' })
    await waitFor(() => {
      const msgs = clientThreads.get(1)?.messages.slice(beforeApprovalsCount) ?? []
      return msgs.some((m) => m.kind === 'permission' && m.approved === null)
    }, 'id=1 first sequential approval')
    const firstApproval = clientThreads
      .get(1)
      .messages.slice(beforeApprovalsCount)
      .find((m) => m.kind === 'permission' && m.approved === null)
    assert.equal(
      firstApproval.options.find((option) => option.id === 'allow-always')?.name,
      'Always allow `pnpm dev` in this project',
    )
    send(choose(firstApproval, 'allow-once'))

    await waitFor(() => {
      const msgs = clientThreads.get(1)?.messages.slice(beforeApprovalsCount) ?? []
      return msgs.some(
        (m) => m.kind === 'permission' && m.entry !== firstApproval.entry && m.approved === null,
      )
    }, 'id=1 second sequential approval')
    const secondApproval = clientThreads
      .get(1)
      .messages.slice(beforeApprovalsCount)
      .find(
        (m) => m.kind === 'permission' && m.entry !== firstApproval.entry && m.approved === null,
      )
    send({ v: 1, op: 'permission', id: 1, entry: secondApproval.entry, allow: false })
    await waitFor(() => clientThreads.get(1)?.running === false, 'id=1 dual approvals finished')

    // Only an explicit choice of the precise agent option may persist a grant.
    send({ v: 1, op: 'prompt', id: 1, text: '/approvals single' })
    const pendingSingle = () =>
      clientThreads.get(1).messages.find((m) => m.kind === 'permission' && m.approved === null)
    await waitFor(() => pendingSingle() !== undefined, 'single approval')
    const single = pendingSingle()
    send(choose(single, 'allow-always'))
    await waitFor(() => clientThreads.get(1).running === false, 'single approval finished')
    assert.equal(
      clientThreads.get(1).messages.find((m) => m.entry === single.entry).result,
      'allow_always',
    )
    assert.match(clientThreads.get(1).messages.at(-1).text, /Answer: `allow-always`/)

    // /requests reports usage. It must not produce a permission just because of its name.
    send({ v: 1, op: 'prompt', id: 6, text: '/requests --hold 10' })
    await waitFor(
      () =>
        clientThreads.get(6)?.running === false &&
        clientThreads
          .get(6)
          .messages.some((m) => m.kind === 'assistant' && m.text.includes('One request answers')),
      'usage-only request finished',
    )
    assert.equal(
      clientThreads.get(6).messages.some((m) => m.kind === 'permission'),
      false,
    )

    // 5. Large history + pagination (`/large-history` + `page`) + concurrent `/tool-storm` + `watch` switching.
    send({ v: 1, op: 'prompt', id: 2, text: '/large-history' })
    // Import attaches asynchronously and changes the foreground session. Make the
    // storm the last attachment so its foreground-only suggestion is deterministic.
    await waitFor(() => clientThreads.has(2), 'large-history attachment')
    send({ v: 1, op: 'prompt', id: 3, text: '/tool-storm --count 40' })

    await waitFor(
      () =>
        clientThreads.get(2)?.running === false &&
        clientThreads.get(2)?.more === true &&
        clientThreads.get(3)?.running === false,
      'id=2 large-history initial page and id=3 tool-storm completion',
    )

    const initialHistoryCount = clientThreads.get(2).messages.length
    assert.ok(
      initialHistoryCount >= 60 && initialHistoryCount < 1002,
      `Expected paged initial history on id=2, got ${initialHistoryCount}`,
    )
    assert.ok(
      (frameStats.get(3)?.incremental ?? 0) >= 2,
      'Expected incremental batches during /tool-storm on id=3',
    )
    assert.equal(
      clientThreads.get(3).messages.filter((m) => m.kind === 'tool').length,
      40,
      'Expected all 40 tool entries on id=3 without loss',
    )

    await waitFor(
      () => clientThreads.get(3)?.info?.suggestion === 'Run the tests to verify the fix',
      'post-turn suggestion for id=3',
      12000,
    )
    assert.ok(
      frames.some(
        (frame) => frame.op === 'thread' && frame.id === 3 && frame.info?.turnStartedAt > 0,
      ),
      'A live turn must include the start timestamp from the host',
    )
    // Compare the real fake-agent reports, including its model-only window from /usage.
    await waitFor(
      () => clientThreads.get(3)?.info?.plan?.limits.some((limit) => limit.scope === 'Fake'),
      'subscription report for the current model',
    )
    const meter = clientThreads.get(3).info
    assert.deepEqual(
      [meter.contextUsed, meter.contextSize, meter.contextPercent],
      [12_000, 200_000, 6],
    )
    const { tokens, cost, lastRequest } = meter.usage
    assert.deepEqual(tokens, {
      total: 2720,
      input: 900,
      output: 420,
      thought: 80,
      cacheRead: 1200,
      cacheWrite: 200,
    })
    assert.deepEqual(cost, { amount: 0.036, currency: 'USD', estimated: false, partial: false })
    assert.ok(lastRequest.at > 0 && Number.isSafeInteger(lastRequest.ms) && lastRequest.ms >= 0)
    for (const field of ['input', 'output', 'cacheRead', 'cacheWrite']) {
      assert.equal(lastRequest[field], tokens[field])
    }
    assert.equal(meter.plan.label, 'Fake Pro')
    for (const [kind, scope, used] of [
      ['five_hour', null, 19],
      ['seven_day', null, 32],
      ['seven_day', 'Fake', 7],
    ]) {
      const limit = meter.plan.limits.find((item) => item.kind === kind && item.scope === scope)
      assert.equal(limit.usedPercent, used)
      assert.ok(limit.holding && limit.resetsAt > lastRequest.at)
      assert.equal(limit.amount, null, 'The fake-agent reports percentages only')
    }
    assert.equal(
      frames.some((f) => f.op === 'requests'),
      false,
    )
    const read = { v: 1, op: 'requests', id: 3, token: 7011 }
    send(read)
    await waitFor(
      () => frames.some((f) => f.op === 'requests' && f.token === read.token),
      'ACP requests tab',
    )
    const response = frames.find((f) => f.op === 'requests' && f.token === read.token)
    assert.equal(response.id, read.id)
    assert.equal(response.page.more, false)
    assert.equal(response.page.rows.length, 1)
    const [turn] = response.page.rows
    assert.equal(turn.prompt, '/tool-storm --count 40')
    assert.equal(turn.status, 'done')
    assert.equal(turn.stop, 'end_turn')
    assert.equal(turn.tools, 35) // The remaining five tool calls are thinking.
    assert.deepEqual(turn.tokens, {
      input: 900,
      output: 420,
      cacheRead: 1200,
      cacheWrite: 200,
      reasoning: 80,
    })
    assert.equal(turn.received.find((part) => part.label === 'tool_call').count, 40)
    assert.equal(
      turn.records,
      [...turn.sent, ...turn.received].reduce((n, part) => n + part.count, 0),
    )
    assert.ok(!('raw' in turn) && !('params' in turn))
    assert.equal(
      frames.some((frame) => frame.op === 'records'),
      false,
    )
    const detail = { v: 1, op: 'records', id: 3, token: 7100, turn: turn.id }
    send(detail)
    await waitFor(
      () => frames.some((frame) => frame.op === 'records' && frame.token === detail.token),
      'ACP redacted request records',
    )
    const checked = frames.find((frame) => frame.op === 'records' && frame.token === detail.token)
    const records = JSON.parse(checked.text)
    assert.equal(checked.id, detail.id)
    assert.equal(checked.omitted, 0)
    assert.equal(records.length, turn.records)
    assert.equal(checked.text, JSON.stringify(records, null, 2))
    assert.equal(records[0].method, 'session/prompt')
    assert.equal(records[0].jsonrpc, '2.0')
    assert.ok(Number.isSafeInteger(records[0].id))
    assert.deepEqual(records[0].params, { sessionId: '<redacted>', prompt: '<redacted>' })
    const updates = records.flatMap((item) => (item.params?.update ? [item.params.update] : []))
    assert.equal(updates.filter((update) => update.sessionUpdate === 'tool_call').length, 40)
    assert.equal(updates.filter((update) => update.sessionUpdate === 'tool_call_update').length, 80)
    assert.equal(updates.filter((update) => update.status === 'failed').length, 1)
    assert.equal(records.at(-1).result.stopReason, 'end_turn')
    assert.equal(records.at(-1).result.usage.totalTokens, 2720)
    assert.doesNotMatch(
      checked.text,
      /tool-storm|issueToken|storm-|Scanning the repository|https?:|kettu-gpui-preview-/i,
    )
    send({ ...detail, id: 6, token: 7101 })
    await waitFor(
      () => frames.some((frame) => frame.op === 'records' && frame.token === 7101),
      'turn from a different ACP session refused',
    )
    assert.deepEqual(
      frames.find((frame) => frame.op === 'records' && frame.token === 7101),
      {
        v: 1,
        op: 'records',
        id: 6,
        token: 7101,
        text: null,
        omitted: 0,
      },
    )
    send({ ...read, id: 99 })
    await waitFor(
      () => frames.some((f) => f.op === 'requests' && f.id === 99),
      'unstarted request tab',
    )
    assert.deepEqual(
      frames.find((f) => f.op === 'requests' && f.id === 99),
      { ...read, id: 99, page: null, error: 'session_not_started' },
    )
    // Ask explicitly. The fake agent reads a hidden fork and reports all seven categories
    // through session patches. Neither its raw report nor the fork belongs in this thread.
    const report = { v: 1, op: 'context', id: 3 }
    const beforeReport = clientThreads.get(3).messages
    assert.equal(meter.context, null)
    send(report)
    await waitFor(
      () => frames.some((frame) => frame.op === 'context' && frame.id === report.id),
      'idle session context',
    )
    assert.deepEqual(
      frames.find((frame) => frame.op === 'context' && frame.id === report.id),
      { ...report, failed: false },
    )
    await waitFor(
      () => clientThreads.get(3).info.context?.loading === false,
      'context report patch',
    )
    const classification = clientThreads.get(3).info
    assert.deepEqual(
      [classification.contextUsed, classification.contextSize, classification.contextPercent],
      [25_000, 200_000, 13],
    )
    assert.deepEqual(classification.context, {
      loading: false,
      error: false,
      categories: [
        { name: 'System prompt', tokens: 3100, share: 0.016, items: [] },
        { name: 'System tools', tokens: 8400, share: 0.042, items: [] },
        {
          name: 'MCP tools',
          tokens: 640,
          share: 0.003,
          items: [
            { name: 'mcp__fake__search', detail: 'fake', tokens: '340' },
            { name: 'mcp__fake__fetch', detail: 'fake', tokens: '300' },
          ],
        },
        {
          name: 'Memory files',
          tokens: 900,
          share: 0.005,
          items: [{ name: 'Project', detail: 'CLAUDE.md', tokens: '900' }],
        },
        { name: 'Messages', tokens: 12_000, share: 0.06, items: [] },
        { name: 'Free space', tokens: 142_000, share: 0.71, items: [] },
        { name: 'Autocompact buffer', tokens: 33_000, share: 0.165, items: [] },
      ],
    })
    assert.deepEqual(classification.usage, meter.usage)
    assert.deepEqual(clientThreads.get(3).messages, beforeReport)
    assert.ok(frames.some((f) => f.op === 'thread' && f.id === 3 && f.info?.context != null))
    const reports = frames.flatMap((f) =>
      f.op === 'thread' && f.info?.context ? [f.info.context] : [],
    )
    assert.equal(JSON.stringify(reports).includes('kettu-gpui-preview-'), false)
    assert.equal(JSON.stringify(reports).includes('## Context Usage'), false)
    const storm = clientThreads.get(3).messages.filter((m) => m.kind === 'tool')
    assert.equal(storm.filter((m) => m.info.status === 'failed').length, 1)
    const edits = storm.flatMap((m) => m.info.changes)
    assert.equal(edits.length, 6)
    assert.equal(new Set(edits.map((e) => e.path)).size, 6)
    for (const edit of edits) {
      assert.equal(edit.additions, 1)
      assert.equal(edit.deletions, 1)
      assert.match(edit.preview, /- const value = \d+\n\+ const value = \d+/)
    }

    // /tool-storm reports diffs but never writes the working tree. A read-only
    // tool location and another session's changes must not confer access.
    assert.equal(edits[0].path, 'src/clock.ts')
    const readOnly = 'src/http/router.ts'
    assert.ok(storm.some((m) => m.info.kind === 'read' && m.info.path === readOnly))
    assert.equal(
      edits.some((edit) => edit.path === readOnly),
      false,
    )
    assert.equal(
      frames.some((frame) => frame.op === 'workingdiff'),
      false,
    )
    const working = { v: 1, op: 'workingdiff', id: 3, path: edits[0].path }
    let token = 7200
    for (const [change, kind] of [
      [{}, 'same'],
      [{ id: 2 }, 'failed'],
      [{ id: 99 }, 'failed'],
      [{ path: readOnly }, 'failed'],
      [{ path: 'src/../src/clock.ts' }, 'failed'],
      [{ ref: ENV_CANARY }, 'failed'],
      [{ projectPath: PROMPT_CANARY }, 'failed'],
      [{}, 'same'],
    ]) {
      const request = { ...working, ...change, token: token++ }
      const from = frames.length
      send(request)
      const replies = () => frames.slice(from).filter((frame) => frame.token === request.token)
      await waitFor(() => replies().length > 0, `working diff token=${request.token}`)
      assert.deepEqual(replies(), [
        { v: 1, op: working.op, id: request.id, token: request.token, result: { kind } },
      ])
    }
    assert.deepEqual(clientThreads.get(3).messages, beforeReport)

    const watchFramesBefore = frames.filter(
      (f) => f.op === 'thread' && f.id === 1 && f.from === 0,
    ).length
    send({ v: 1, op: 'watch', id: 1 })
    await waitFor(
      () =>
        frames.filter((f) => f.op === 'thread' && f.id === 1 && f.from === 0).length >
        watchFramesBefore,
      'watch switch to id=1',
    )
    send({ v: 1, op: 'watch', id: 2 })
    await waitFor(() => clientThreads.get(2)?.more === true, 'watch switch back to id=2')

    let pageCalls = 0
    while (clientThreads.get(2)?.more) {
      pageCalls += 1
      assert.ok(pageCalls <= 30, 'Too many page requests')
      const prevLen = clientThreads.get(2).messages.length
      send({ v: 1, op: 'page', id: 2 })
      await waitFor(
        () => clientThreads.get(2).messages.length > prevLen || clientThreads.get(2).more === false,
        `id=2 older page #${pageCalls}`,
      )
    }
    assert.ok(pageCalls >= 10, `Expected multi-page history pagination, got ${pageCalls}`)
    assert.equal(
      clientThreads.get(2).messages.length,
      1002,
      'Expected 1,000 replayed entries plus the /large-history prompt and reply',
    )
    assert.equal(
      clientThreads.get(2).messages[0]?.text,
      'Question 1: what does step 1 do?',
      'Oldest replayed entry must sit at index 0 after paging to start',
    )

    // 6. Queue lifecycle during long replies (`queue`, `unqueue`/`removed`, `sendnow`, `now:true`, `cancel`->`paused`, `resume`) + multi-session isolation (id=4 vs id=5).
    send({ v: 1, op: 'queue', id: 4, text: '/cancel', now: false, token: 4001 })
    send({ v: 1, op: 'queue', id: 5, text: '/cancel', now: false, token: 5001 })

    await waitFor(
      () =>
        frames.some((f) => f.op === 'queued' && f.id === 4 && f.token === 4001) &&
        frames.some((f) => f.op === 'queued' && f.id === 5 && f.token === 5001) &&
        clientThreads.get(4)?.running === true &&
        clientThreads.get(5)?.running === true &&
        clientThreads
          .get(4)
          ?.messages.some((m) => m.kind === 'assistant' && m.text.includes('Working on step')) &&
        clientThreads
          .get(5)
          ?.messages.some((m) => m.kind === 'assistant' && m.text.includes('Working on step')),
      'id=4 and id=5 started long turns via op:queue',
    )
    assert.deepEqual(clientThreads.get(4).queue, [])
    assert.equal(clientThreads.get(4).paused, false)
    assert.deepEqual(clientThreads.get(5).queue, [])
    assert.equal(clientThreads.get(5).paused, false)

    // Enqueue 3 items on id=4 and 1 item on id=5 while both long replies are running.
    send({ v: 1, op: 'queue', id: 4, text: '/recall', now: false, token: 4002 })
    send({ v: 1, op: 'queue', id: 4, text: 'draft-to-edit-id4', now: false, token: 4003 })
    send({ v: 1, op: 'queue', id: 4, text: 'manual-sendnow-id4', now: false, token: 4004 })
    send({ v: 1, op: 'queue', id: 5, text: 'isolated-on-id5', now: false, token: 5002 })

    await waitFor(
      () =>
        [4002, 4003, 4004].every((tok) =>
          frames.some((f) => f.op === 'queued' && f.id === 4 && f.token === tok),
        ) &&
        frames.some((f) => f.op === 'queued' && f.id === 5 && f.token === 5002) &&
        clientThreads.get(4)?.queue.length === 3 &&
        clientThreads.get(5)?.queue.length === 1,
      'queued items populated on id=4 and id=5 without cross-session bleed',
    )

    assert.deepEqual(
      clientThreads.get(4).queue.map((q) => q.text),
      ['/recall', 'draft-to-edit-id4', 'manual-sendnow-id4'],
    )
    assert.deepEqual(
      clientThreads.get(5).queue.map((q) => q.text),
      ['isolated-on-id5'],
    )

    // Remove middle item on id=4 (`unqueue` -> `removed` + updated `thread.queue`, then duplicate `unqueue` -> `error` with `entry`).
    const editEntryId = clientThreads.get(4).queue[1].entry
    const sendNowEntryId = clientThreads.get(4).queue[2].entry
    send({ v: 1, op: 'unqueue', id: 4, entry: editEntryId })

    await waitFor(
      () =>
        frames.some((f) => f.op === 'removed' && f.id === 4 && f.entry === editEntryId) &&
        clientThreads.get(4)?.queue.length === 2,
      'id=4 unqueue removed middle entry',
    )
    assert.deepEqual(
      clientThreads.get(4).queue.map((q) => q.text),
      ['/recall', 'manual-sendnow-id4'],
    )
    assert.deepEqual(
      clientThreads.get(5).queue.map((q) => q.text),
      ['isolated-on-id5'],
      'unqueue on id=4 must not touch id=5 queue',
    )

    send({ v: 1, op: 'unqueue', id: 4, entry: editEntryId })
    await waitFor(
      () =>
        frames.some(
          (f) =>
            f.op === 'error' &&
            f.id === 4 &&
            f.error === 'not_found' &&
            f.entry === editEntryId &&
            f.token === undefined,
        ),
      'duplicate unqueue error carries entry id without token',
    )

    // Manual `sendnow` on queued item while id=4 long turn is running.
    send({ v: 1, op: 'sendnow', id: 4, entry: sendNowEntryId })
    await waitFor(
      () =>
        clientThreads.get(4)?.queue.length === 1 &&
        clientThreads
          .get(4)
          ?.messages.some(
            (m) => m.kind === 'assistant' && m.text.includes('Noted mid-turn: manual-sendnow-id4'),
          ),
      'id=4 sendnow steered queued item into running turn',
    )

    // Queue with `now: true` while id=4 long turn is running -> emits `queued` once and steers immediately.
    send({ v: 1, op: 'queue', id: 4, text: 'auto-now-id4', now: true, token: 4005 })
    await waitFor(
      () =>
        frames.some((f) => f.op === 'queued' && f.id === 4 && f.token === 4005) &&
        clientThreads
          .get(4)
          ?.messages.some(
            (m) => m.kind === 'assistant' && m.text.includes('Noted mid-turn: auto-now-id4'),
          ),
      'id=4 queue with now:true accepted once and steered immediately',
    )
    assert.deepEqual(
      clientThreads.get(4).queue.map((q) => q.text),
      ['/recall'],
    )

    // Verify every accepted queue token was emitted via `op: 'queued'` ONCE and ONLY ONCE.
    for (const [expectedId, tok] of [
      [4, 4001],
      [4, 4002],
      [4, 4003],
      [4, 4004],
      [4, 4005],
      [5, 5001],
      [5, 5002],
    ]) {
      assert.equal(
        frames.filter((f) => f.op === 'queued' && f.id === expectedId && f.token === tok).length,
        1,
        `Expected op:queued exactly once for id=${expectedId} token=${tok}`,
      )
    }

    // Cancel id=4 and id=5 while each still has 1 queued item -> turns stop and `paused` becomes `true`.
    send({ v: 1, op: 'cancel', id: 4 })
    send({ v: 1, op: 'cancel', id: 5 })
    await waitFor(
      () =>
        clientThreads.get(4)?.running === false &&
        clientThreads.get(4)?.paused === true &&
        clientThreads.get(5)?.running === false &&
        clientThreads.get(5)?.paused === true,
      'cancelling id=4 and id=5 pauses their remaining queues',
    )

    // Verify queue-only push while id=5 is completely idle: `unqueue` must push `thread` with empty `messages` delta, `queue: []`, `paused: false`.
    const id5EntryId = clientThreads.get(5).queue[0].entry
    const id5QueueOnlyBefore = frameStats.get(5)?.queueOnly ?? 0
    send({ v: 1, op: 'unqueue', id: 5, entry: id5EntryId })
    await waitFor(
      () =>
        frames.some((f) => f.op === 'removed' && f.id === 5 && f.entry === id5EntryId) &&
        clientThreads.get(5)?.queue.length === 0 &&
        clientThreads.get(5)?.paused === false,
      'idle queue-only thread update on id=5 after unqueue',
    )
    assert.ok(
      (frameStats.get(5)?.queueOnly ?? 0) > id5QueueOnlyBefore,
      'Expected queue-only op:thread push when only queue/paused changed on idle session',
    )
    assert.equal(
      clientThreads.get(4).paused,
      true,
      'Clearing id=5 queue must leave id=4 paused queue untouched',
    )

    // Resume id=4 paused queue -> `/recall` drains from queue (`paused: false`, `queue: []`) and completes its turn.
    send({ v: 1, op: 'resume', id: 4 })
    await waitFor(
      () =>
        clientThreads.get(4)?.paused === false &&
        clientThreads.get(4)?.queue.length === 0 &&
        clientThreads.get(4)?.running === false &&
        clientThreads.get(4)?.messages.some((m) => m.kind === 'user' && m.text === '/recall'),
      'id=4 resumeQueue drained /recall and finished turn',
    )

    // 7. Drive real fake-agent side questions on the two existing sessions.
    await verifyLiveSideChat({ send, waitFor, frames, clientThreads })

    // 8. Close stdin (EOF) and verify graceful exit + zero leftover temporary directories + zero leaks.
    const exitPromise = new Promise((resolve, reject) => {
      child.once('error', reject)
      child.once('exit', (code, signal) => resolve({ code, signal }))
    })
    child.stdin.end()

    const { code, signal } = await exitPromise
    rl.close()
    assert.equal(code, 0, `Expected exit code 0 on stdin EOF, got ${code} (stderr: ${stderrText})`)
    assert.equal(signal, null)
    assert.deepEqual(
      readdirSync(sandboxTmp),
      [],
      'Temporary directory sandbox must have zero leftover directories after stdin EOF',
    )

    const allStdout = rawStdoutLines.join('\n')
    assert.equal(allStdout.includes(ENV_CANARY), false, 'stdout must never leak env secrets')
    assert.equal(allStdout.includes('developer@example.com'), false, 'No account email in frames')
    assert.equal(
      allStdout.includes(PROMPT_CANARY),
      false,
      'error frames must never echo untrusted text',
    )
    assert.equal(stderrText.includes(ENV_CANARY), false, 'stderr must never leak env secrets')
    assert.equal(stderrText.includes(PROMPT_CANARY), false, 'stderr must never leak prompt text')
    assert.equal(stderrText.includes(sandboxTmp), false, 'stderr must never leak temp paths')
  } finally {
    if (child && child.exitCode === null) {
      child.kill()
      await new Promise((resolve) => child.once('exit', resolve))
    }
    rmSync(sandboxTmp, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
}

async function verifyWorkingDiffProtocol() {
  const protocol = await import(pathToFileURL(path.join(outBundleDir, 'protocol.cjs')).href)
  const parse = protocol.parseAdapterRequest ?? protocol.default?.parseAdapterRequest
  const read = { v: 1, op: 'workingdiff', id: 3, token: 0xffff_ffff, path: 'src/clock.ts' }
  const reject = (error) => ({ ok: false, id: read.id, op: read.op, token: read.token, error })
  assert.deepEqual(parse(JSON.stringify(read)), { ok: true, request: read })
  for (const token of [undefined, -1, 1.5, 0x100000000, '1']) {
    assert.deepEqual(parse(JSON.stringify({ ...read, token })), {
      ok: false,
      op: read.op,
      id: read.id,
      error: 'invalid_token',
    })
  }
  for (const extra of [
    { oldPath: ENV_CANARY },
    { ref: null },
    { unborn: false },
    { sessionId: ENV_CANARY },
    { projectPath: ENV_CANARY },
  ]) {
    assert.deepEqual(parse(JSON.stringify({ ...read, ...extra })), reject('unexpected_field'))
  }
  for (const file of [
    undefined,
    null,
    '',
    ' ',
    '../clock.ts',
    './src/clock.ts',
    'src/../clock.ts',
    'src//clock.ts',
    '/clock.ts',
    'X:\\clock.ts',
    '\\\\share\\clock.ts',
    '.git/config',
    'src/file.ts:stream',
    'src/con.txt',
    'src/clock.ts.',
    'src/clock.ts ',
    'src/clock\0.ts',
    'src/\udc00.ts',
    'x'.repeat(256),
    'x/'.repeat(2048) + 'f',
  ]) {
    assert.deepEqual(parse(JSON.stringify({ ...read, path: file })), reject('invalid_path'))
  }
}

async function verifyWorkingDiffFiles() {
  const host = await import(pathToFileURL(path.join(outBundleDir, 'test-host.cjs')).href)
  const createWorkingProject = host.createWorkingProject ?? host.default?.createWorkingProject
  const disposeWorkingProject = host.disposeWorkingProject ?? host.default?.disposeWorkingProject
  const createRequestProcessor = host.createRequestProcessor ?? host.default?.createRequestProcessor
  const ReplicaManager = host.ReplicaManager ?? host.default?.ReplicaManager
  const working = await createWorkingProject()
  const { dir, project } = working
  assert.equal(path.dirname(dir), await fs.realpath(os.tmpdir()))
  assert.match(path.basename(dir), /^kettu-gpui-preview-/u)
  assert.equal(project, path.join(dir, 'project'))
  const outside = path.join(dir, 'sibling')
  const name = 'src/clock.ts'
  const disk = path.join(project, name)
  const paths = [name, 'src', 'src/clock.ts/child', 'src/hard.ts', 'src/link', 'src/link/clock.ts']
  const port = {
    async request(method, params) {
      if (['sessions.watch', 'sessions.show', 'sessions.unwatch'].includes(method)) return
      if (method !== 'sessions.open') throw new Error(`Unexpected RPC ${method}`)
      const id = params.sessionId
      return {
        session: {
          id: id === 'mismatched' ? 'different' : id,
          agentId: id === 'external' ? 'other-agent' : 'fake-agent',
          origin: id === 'subagent' ? 'subagent' : 'user',
          projectPath: id === 'foreign' ? outside : project,
          config: [],
          status: 'ready',
          queue: [],
          queuePaused: false,
        },
        entries: [
          { kind: 'user', id: 'user', content: [{ type: 'text', text: 'review' }] },
          {
            kind: 'tool',
            id: 'edit',
            title: 'Edit',
            toolKind: 'edit',
            status: 'completed',
            locations: [],
            permission: null,
            permissionResult: null,
            content: paths.map((file) => ({
              type: 'diff',
              path: path.join(project, file),
              oldText: 'old\n',
              newText: 'edited\n',
            })),
          },
        ],
        seq: 1,
        older: null,
        plan: null,
      }
    },
  }

  const failed = { kind: 'failed' }
  async function exercise(scope, test) {
    const frames = []
    const deps = { port, projectPath: project, emit: (frame) => frames.push(frame) }
    const replicas = new ReplicaManager({ ...deps, working: scope })
    const processor = createRequestProcessor({ ...deps, replicas, isShuttingDown: () => false })
    let token = 0
    const read = async (file = name) => {
      frames.length = 0
      const request = { v: 1, op: 'workingdiff', id: 0, token: token++, path: file }
      processor.processLine(JSON.stringify(request))
      await processor.drain()
      assert.equal(frames.length, 1)
      const { result, ...reply } = frames[0]
      assert.deepEqual(reply, { v: 1, op: request.op, id: 0, token: request.token })
      assert.equal(JSON.stringify(result).includes(ENV_CANARY), false)
      return result
    }
    try {
      await replicas.attachNewSession(0, 'local')
      const edit = frames.find((f) => f.op === 'thread').messages.find((m) => m.kind === 'tool')
      assert.deepEqual(
        edit.info.changes.map((item) => item.path),
        paths,
      )
      await test({ read, replicas, processor, frames })
    } finally {
      await replicas.close()
    }
  }

  try {
    await fs.mkdir(path.join(project, 'src'))
    await fs.mkdir(outside)
    const hidden = path.join(outside, 'clock.ts')
    await fs.writeFile(hidden, ENV_CANARY)
    await fs.writeFile(path.join(project, 'src/unreported.ts'), ENV_CANARY)
    await fs.link(hidden, path.join(project, 'src/hard.ts'))
    await fs.symlink(
      outside,
      path.join(project, 'src/link'),
      process.platform === 'win32' ? 'junction' : 'dir',
    )

    await exercise(working, async ({ read, replicas, processor, frames }) => {
      assert.deepEqual(await read(), { kind: 'same' })
      await fs.writeFile(disk, 'first\n第二行 🦊\n')
      const expected = {
        kind: 'text',
        change: {
          path: name,
          created: true,
          additions: 2,
          deletions: 0,
          preview: '@@ -0,0 +1,2 @@\n+ first\n+ 第二行 🦊',
        },
      }
      assert.deepEqual(await read(), expected)
      assert.deepEqual(await read('SRC/CLOCK.TS'), process.platform === 'win32' ? expected : failed)
      if (process.platform === 'win32') assert.deepEqual(await read('src\\clock.ts'), expected)
      for (const invalid of ['src/unreported.ts', ...paths.slice(1)]) {
        assert.deepEqual(await read(invalid), failed, invalid)
      }

      // Windows chmod cannot reliably deny reads. Inject EACCES only for the owned
      // file in this verifier process, then confirm a fresh read works again.
      const original = fs.lstat
      let denied = 0
      const guard = mock.method(fs, 'lstat', async (file, ...args) => {
        if (file !== disk) return original(file, ...args)
        denied++
        throw Object.assign(new Error(ENV_CANARY), { code: 'EACCES' })
      })
      try {
        assert.deepEqual(await read(), failed)
        assert.ok(denied > 0)
      } finally {
        guard.mock.restore()
      }
      assert.deepEqual(await read(), expected)

      await fs.writeFile(disk, '')
      assert.deepEqual(await read(), {
        kind: 'text',
        change: { path: name, created: true, additions: 0, deletions: 0, preview: '' },
      })
      await fs.writeFile(disk, 'first\r\npassword=' + ENV_CANARY)
      const redacted = await read()
      assert.equal(redacted.change.additions, 2)
      assert.equal(
        redacted.change.preview,
        '@@ -0,0 +1,2 @@\n+ first\n+ password=<redacted>\n\\ No newline at end of file',
      )
      await fs.writeFile(disk, 'before\0after')
      assert.deepEqual(await read(), { kind: 'binary' })
      await fs.writeFile(disk, Buffer.alloc(1024 * 1024 + 1, 97))
      assert.deepEqual(await read(), { kind: 'large' })
      await fs.writeFile(disk, 'line\n'.repeat(400))
      const lines = await read()
      assert.equal(lines.change.additions, 400)
      assert.equal(lines.change.preview.split('\n').length, 301)
      assert.match(lines.change.preview, /\n…$/u)
      // An odd number of BMP characters forces the UTF-16 limit into a surrogate pair.
      await fs.writeFile(disk, 'x' + '🦊'.repeat(20_000) + '\n')
      const long = await read()
      assert.equal(long.change.additions, 1)
      assert.ok(long.change.preview.length <= 32 * 1024 + 2)
      assert.match(long.change.preview, /\n…$/u)
      assert.equal(Buffer.from(long.change.preview).toString(), long.change.preview)

      // Dispatch both clicks and revoke the tool edit before the first asynchronous
      // filesystem check returns. One refusal, and no content, should reach this slot.
      const key = { v: 1, op: 'workingdiff', id: 0, token: 999 }
      const pending = JSON.stringify({ ...key, path: name })
      frames.length = 0
      processor.processLine(pending)
      processor.processLine(pending)
      replicas.receivePatchBatch({
        sessionId: 'local',
        seq: 2,
        patches: [{ op: 'entry.update', id: 'edit', changes: { undone: true } }],
      })
      await processor.drain()
      assert.deepEqual(
        frames.filter((f) => f.op !== 'thread'),
        [{ ...key, result: failed }],
      )
      assert.deepEqual(await read(), failed)

      // Reusing the numeric slot must discard any reply for its predecessor.
      await replicas.attachNewSession(0, 'replacement')
      frames.length = 0
      processor.processLine(pending)
      await replicas.attachNewSession(0, 'next')
      await processor.drain()
      assert.deepEqual(
        frames.filter((f) => f.op !== 'thread'),
        [],
      )

      for (const id of ['mismatched', 'external', 'subagent', 'foreign']) {
        await replicas.attachNewSession(0, id)
        assert.deepEqual(await read(), failed, id)
      }
    })

    // A plain project path or even a copy of the factory's fields grants no access.
    for (const scope of [undefined, { ...working }]) {
      await exercise(scope, async ({ read }) => assert.deepEqual(await read(), failed))
    }
    await assert.rejects(disposeWorkingProject({ ...working }), /Unknown preview folder/u)
    assert.ok(existsSync(disk), 'An unrecognized handle cannot dispose of the real workspace')
    // A nested repository invalidates the unborn-tree assumption.
    await fs.mkdir(path.join(project, 'src/.git'))
    await exercise(working, async ({ read }) => assert.deepEqual(await read(), failed))
  } finally {
    await disposeWorkingProject(working)
  }
  assert.equal(existsSync(dir), false)
  await assert.rejects(disposeWorkingProject(working), /Unknown preview folder/u)
  await exercise(working, async ({ read }) => assert.deepEqual(await read(), failed))
}

async function verifyLiveSideChat({ send, waitFor, frames, clientThreads }) {
  // Both main threads have finished, including their queue edits. Reuse a main queue token
  // on both ids: a side rejection must never trigger prompt/queue draft recovery.
  const start = frames.length
  const main = new Map(clientThreads)
  const chat = (id) => frames.findLast((f) => f.op === 'side' && f.id === id)?.chat
  let sent = 0
  const command = async (request, ok = true) => {
    const { id, token } = request
    sent++
    const from = frames.length
    send({ v: 1, ...request })
    const replies = () => frames.slice(from).filter((f) => f.id === id && f.token === token)
    await waitFor(() => replies().length > 0, `${request.op} acknowledgement on id=${id}`)
    assert.deepEqual(replies(), [{ v: 1, op: 'sideack', id, token, ok }])
  }
  await command({ op: 'sideask', id: 99, token: 1, question: PROMPT_CANARY }, false)
  await command({ op: 'sideask', id: 4, token: 4002, question: ' ', quote: PROMPT_CANARY }, false)
  await command({ op: 'sideunqueue', id: 4, token: 4003, entry: 'missing-side-item' }, false)

  const ask = async (id, token, question, quote) => {
    await command({ op: 'sideask', id, token, question, quote })
    // The host can coalesce 'answering' and 'answered' and push either before the ack.
    await waitFor(() => {
      const entry = chat(id)?.entries.at(-1)
      return entry?.question === question && entry.status !== 'answering'
    }, `side answer on id=${id}`)
    const state = chat(id)
    const { id: entryId, elapsedMs } = state.entries[0]
    assert.match(entryId, /\S/u)
    assert.ok(Number.isSafeInteger(elapsedMs) && elapsedMs >= 0)
    assert.ok(['fork', 'hidden'].includes(state.route))
    assert.deepEqual(state, {
      route: state.route,
      entries: [
        {
          id: entryId,
          question,
          quote: quote ?? null,
          status: 'answered',
          answer: `Side answer: ${question}`,
          elapsedMs,
          ...(state.route === 'fork' ? { sawFork: true } : {}),
        },
      ],
      queue: [],
      omitted: 0,
    })
    return state
  }
  const [first, second] = await Promise.all([
    ask(4, 4001, 'side-only-four 🦊', 'quoted-four\n第二行'),
    ask(5, 4001, 'side-only-five'),
  ])
  assert.notEqual(first.entries[0].id, second.entries[0].id)

  await command({ op: 'sideclear', id: 4, token: 4004, undo: false })
  await waitFor(() => chat(4)?.entries.length === 0, 'cleared side chat on id=4')
  assert.deepEqual(chat(4), { ...first, entries: [] })
  assert.deepEqual(chat(5), second)
  await command({ op: 'sideclear', id: 4, token: 4005, undo: true })
  await waitFor(() => chat(4)?.entries.length === 1, 'restored side chat on id=4')
  assert.deepEqual(chat(4), first)

  // Send undo without waiting for either the first ack or its state patch. The final
  // watch forces a flush even when both changes fit into one replica batch.
  await Promise.all([
    command({ op: 'sideclear', id: 5, token: 5001, undo: false }),
    command({ op: 'sideclear', id: 5, token: 5002, undo: true }),
  ])
  await command({ op: 'sideclear', id: 5, token: 5003, undo: true }, false)
  await command({ op: 'sidestop', id: 4, token: 4006 }, false)

  // A new question supersedes an earlier clear. A stale undo cannot bring back the old chat.
  await command({ op: 'sideclear', id: 4, token: 4007, undo: false })
  await waitFor(() => chat(4)?.entries.length === 0, 'cleared id=4 before a new question')
  const replacement = await ask(4, 4008, 'side-only-new')
  await command({ op: 'sideclear', id: 4, token: 4009, undo: true }, false)
  for (const [id, expected] of [
    [5, second],
    [4, replacement],
  ]) {
    const from = frames.length
    send({ v: 1, op: 'watch', id })
    await waitFor(
      () =>
        chat(id)?.entries.length === 1 &&
        frames.slice(from).some((f) => f.op === 'thread' && f.id === id && f.from === 0),
      `main thread replay after side chat on id=${id}`,
    )
    assert.deepEqual(chat(id), expected)
    for (const key of ['messages', 'queue', 'paused', 'running']) {
      assert.deepEqual(clientThreads.get(id)[key], main.get(id)[key], `main id=${id} ${key}`)
    }
  }
  const emitted = frames.slice(start)
  assert.equal(emitted.filter((f) => f.op === 'sideack').length, sent)
  for (const frame of emitted) {
    assert.ok(['thread', 'side', 'sideack'].includes(frame.op), `Unexpected ${frame.op}`)
    if (frame.op === 'thread') {
      assert.doesNotMatch(JSON.stringify(frame), /side-only-|quoted-four|Side answer:/u)
    }
  }
}

async function verifySideProtocol() {
  const protocol = await import(pathToFileURL(path.join(outBundleDir, 'protocol.cjs')).href)
  const parse = protocol.parseAdapterRequest ?? protocol.default?.parseAdapterRequest
  const display = protocol.displaySideChat ?? protocol.default?.displaySideChat
  const base = { v: 1, id: 7, token: 0xffff_ffff }
  const ask = { ...base, op: 'sideask', question: 'follow-up' }
  const full = '🦊'.repeat(8000)
  for (const request of [
    ask,
    { ...ask, token: 0, question: full, quote: full },
    { ...base, op: 'sideclear', undo: true },
    { ...base, op: 'sideclear', undo: false },
    { ...base, op: 'sidestop' },
    { ...base, op: 'sideunqueue', entry: 'item-1' },
  ]) {
    assert.deepEqual(parse(JSON.stringify(request)), { ok: true, request })
  }
  for (const [request, error] of [
    [{ ...ask, question: ' \n' }, 'empty_text'],
    [{ ...ask, question: full + 'x' }, 'text_too_long'],
    [{ ...ask, quote: full + 'x' }, 'text_too_long'],
    [{ ...ask, quote: null }, 'missing_text'],
    [{ ...ask, question: '\ud800' }, 'invalid_request'],
    [{ ...ask, quote: '\udc00' }, 'invalid_request'],
    [{ ...ask, agentId: ENV_CANARY }, 'unexpected_field'],
    [{ ...ask, sessionId: ENV_CANARY }, 'unexpected_field'],
    [{ ...base, op: 'sidestop', entry: null }, 'unexpected_field'],
    [{ ...base, op: 'sideclear', undo: 1 }, 'invalid_request'],
    [{ ...base, op: 'sideunqueue', entry: '../file' }, 'invalid_entry'],
  ]) {
    assert.deepEqual(parse(JSON.stringify(request)), {
      ok: false,
      op: request.op,
      id: base.id,
      token: base.token,
      error,
    })
  }
  for (const token of [undefined, -1, 1.5, 0x100000000, '1']) {
    assert.deepEqual(parse(JSON.stringify({ ...ask, token })), {
      ok: false,
      op: ask.op,
      id: base.id,
      error: 'invalid_token',
    })
  }

  // Bounds keep the newest history without cutting a pending draft or a surrogate pair.
  const pending = { id: 'pending', question: full, quote: full }
  const session = {
    agentId: 'fake-agent',
    sideChat: {
      route: 'hidden',
      entries: Array.from({ length: 51 }, (_, i) => ({
        id: `entry-${i}`,
        question: 'q',
        quote: null,
        agentId: 'fake-agent',
        answer: i === 50 ? 'a'.repeat(31_998) + '🦊x' : 'a',
        status: 'answered',
        error: ENV_CANARY,
        steps: [ENV_CANARY],
      })),
      queue: [{ ...pending, secret: ENV_CANARY, images: [ENV_CANARY] }],
    },
  }
  const chat = display(session)
  assert.equal(chat.omitted, 1)
  assert.equal(chat.entries.length, 50)
  assert.equal(chat.entries[0].id, 'entry-1')
  assert.equal(chat.entries.at(-1).answer, 'a'.repeat(31_998) + '…')
  assert.deepEqual(chat.queue, [pending])
  assert.equal(JSON.stringify(chat).includes(ENV_CANARY), false)

  // Project durations and whole-fork provenance only, never timestamps or raw context.
  const answer = (extra) =>
    display({
      agentId: 'fake-agent',
      sideChat: { route: 'fork', entries: [{ ...session.sideChat.entries[1], ...extra }] },
    }).entries[0]
  const plain = { id: 'entry-1', question: 'q', quote: null, answer: 'a', status: 'answered' }
  const saw = { source: 'fork', compacted: 0, copy: ENV_CANARY }
  assert.deepEqual(answer({ askedAt: 20, answeredAt: 37, saw }), {
    ...plain,
    elapsedMs: 17,
    sawFork: true,
  })
  assert.deepEqual(answer({ askedAt: 20, answeredAt: 20 }), { ...plain, elapsedMs: 0 })
  for (const invalid of [
    {},
    { askedAt: 20, answeredAt: null },
    { askedAt: 20, answeredAt: 19, saw: { ...saw, compacted: 1 } },
    { askedAt: 0, answeredAt: 1, saw: { ...saw, source: 'copy' } },
    { askedAt: 1.5, answeredAt: 2 },
    { askedAt: 1, answeredAt: Number.MAX_SAFE_INTEGER + 1 },
  ]) {
    assert.deepEqual(answer(invalid), plain)
  }
  assert.deepEqual(display({ ...session, origin: 'subagent' }), {
    route: 'none',
    entries: [],
    queue: [],
    omitted: 0,
  })
}

// The fake agent answers in one chunk. Hold an in-flight question in the replica to
// test the queue and stop RPCs without racing that answer or adding timer sleeps.
async function verifySideQueue() {
  const host = await import(pathToFileURL(path.join(outBundleDir, 'test-host.cjs')).href)
  const replica = await import(pathToFileURL(path.join(outBundleDir, 'replica.cjs')).href)
  const createRequestProcessor = host.createRequestProcessor ?? host.default?.createRequestProcessor
  const ReplicaManager = replica.ReplicaManager ?? replica.default?.ReplicaManager
  const calls = []
  const frames = []
  const entry = { id: 'one', question: 'first', quote: null, status: 'answering', answer: '' }
  const queued = { id: 'two', question: 'next', quote: 'quoted' }
  const sideChat = { route: 'fork', entries: [{ ...entry, agentId: 'fake-agent' }] }
  let snapshots = 0
  const port = {
    async request(method, params) {
      if (['sessions.watch', 'sessions.show', 'sessions.unwatch'].includes(method)) return
      const refetch = method === 'sessions.snapshot'
      if (refetch) snapshots++
      if (method === 'sessions.open' || refetch) {
        return {
          session: {
            id: params.sessionId,
            agentId: 'fake-agent',
            config: [],
            status: 'running',
            queue: [],
            queuePaused: false,
            sideChat: refetch ? { ...sideChat, queue: [queued] } : sideChat,
          },
          entries: [{ kind: 'user', id: 'main', content: [{ type: 'text', text: 'main' }] }],
          seq: refetch ? 4 : 1,
          older: null,
          plan: null,
        }
      }
      calls.push([method, params])
      if (method === 'sessions.sideAsk') {
        if (params.question === 'reject') throw new Error(ENV_CANARY)
        return { outcome: 'queued', itemId: queued.id }
      }
      if (method === 'sessions.sideUnqueue') return { removed: true }
      if (method === 'sessions.sideStop') return
      throw new Error(`Unexpected RPC ${method}`)
    },
  }
  const deps = { port, projectPath: repoRoot, emit: (frame) => frames.push(frame) }
  const replicas = new ReplicaManager(deps)
  const processor = createRequestProcessor({ ...deps, replicas, isShuttingDown: () => false })
  const sessionId = 'side-queue'
  await replicas.attachNewSession(0, sessionId)
  frames.length = 0
  const check = async (token, request, ok) => {
    processor.processLine(JSON.stringify({ v: 1, id: 0, token, ...request }))
    await processor.drain()
    assert.deepEqual(frames.splice(0), [{ v: 1, op: 'sideack', id: 0, token, ok }])
  }
  await check(1, { op: 'sideask', question: 'reject' }, false)
  await check(2, { op: 'sideask', question: 'next', quote: 'quoted' }, true)
  replicas.receivePatchBatch({
    sessionId,
    seq: 2,
    patches: [{ op: 'session.update', changes: { sideChat: { ...sideChat, queue: [queued] } } }],
  })
  assert.deepEqual(frames.splice(0), [
    {
      v: 1,
      op: 'side',
      id: 0,
      chat: { route: 'fork', entries: [entry], queue: [queued], omitted: 0 },
    },
  ])
  // Skip seq 3, then watch the same session. Neither the replacement snapshot
  // nor the forced main thread replay should redraw an unchanged side queue.
  replicas.receivePatchBatch({
    sessionId,
    seq: 4,
    patches: [{ op: 'session.update', changes: { status: 'running' } }],
  })
  await replicas.watch(0)
  assert.equal(snapshots, 1)
  assert.deepEqual(
    frames.splice(0).map((f) => f.op),
    ['thread'],
  )
  await check(3, { op: 'sideunqueue', entry: 'main' }, false)
  await check(4, { op: 'sideunqueue', entry: queued.id }, true)
  await check(5, { op: 'sidestop' }, true)
  assert.deepEqual(calls, [
    ['sessions.sideAsk', { sessionId, question: 'reject' }],
    ['sessions.sideAsk', { sessionId, question: 'next', quote: 'quoted' }],
    ['sessions.sideUnqueue', { sessionId, itemId: queued.id }],
    ['sessions.sideStop', { sessionId }],
  ])
  await replicas.close()
}

async function verifyPermissionChoices() {
  const protocol = await import(pathToFileURL(path.join(outBundleDir, 'protocol.cjs')).href)
  const replica = await import(pathToFileURL(path.join(outBundleDir, 'replica.cjs')).href)
  const parse = protocol.parseAdapterRequest ?? protocol.default?.parseAdapterRequest
  const same = protocol.sameWireMessage ?? protocol.default?.sameWireMessage
  const displayInfo = protocol.displayInfo ?? protocol.default?.displayInfo
  const diff = protocol.diffThreadMessages ?? protocol.default?.diffThreadMessages
  const MessageMapper = protocol.MessageMapper ?? protocol.default?.MessageMapper
  const mapper = new MessageMapper()
  const file = { type: 'diff', path: 'file.ts', oldText: 'keep\nold\n', newText: 'keep\nnew\n' }
  const tool = (overrides = {}) => {
    const edit = {
      kind: 'tool',
      id: 'edit',
      title: 'Edit',
      status: 'completed',
      toolKind: 'edit',
      locations: [],
      content: [file],
      permission: null,
      permissionResult: null,
      ...overrides,
    }
    return mapper.mapThread({ order: ['edit'], byId: { edit } })[0]
  }
  const completed = tool()
  const [changed] = completed.info.changes
  assert.equal(changed.additions, 1)
  assert.equal(changed.deletions, 1)
  assert.equal(changed.created, false)
  assert.match(changed.preview, / {2}keep\n- old\n\+ new/)
  assert.equal(same(completed, tool()), true)
  for (const state of [{ undone: true }, { status: 'failed' }, { status: 'in_progress' }]) {
    const inactive = tool(state)
    assert.deepEqual(inactive.info.changes, [])
    assert.equal(same(completed, inactive), false)
  }
  const large = tool({ content: [{ ...file, oldText: null, newText: '🐾'.repeat(20000) + '\n' }] })
    .info.changes[0]
  assert.equal(large.created, true)
  assert.match(large.preview, /…$/)
  assert.equal(Buffer.from(large.preview).toString(), large.preview)
  const speed = {
    basis: 'overall',
    last: { tokens: 100, ms: 2000, firstTokenMs: 87, approx: false },
    turn: { since: 3, requests: 1, ms: 2000, tokens: 100, approx: 0 },
  }
  const live = displayInfo({ config: [], turnStartedAt: 3, thinkingTokens: 12, speed })
  assert.equal(live.thinkingTokens, 12)
  assert.equal(live.outputRate, 50)
  assert.equal(live.firstTokenMs, 87)
  const next = displayInfo({ config: [], turnStartedAt: 4, thinkingTokens: null, speed })
  assert.equal(next.thinkingTokens, undefined)
  assert.equal(next.outputRate, undefined)
  assert.equal(next.firstTokenMs, undefined)
  const summary = displayInfo({
    title: 'Review',
    createdAt: 1,
    updatedAt: 9,
    turnStartedAt: 3,
    suggestion: '  Next step ',
    usage: { size: 1000, used: 344 },
    config: [
      {
        type: 'select',
        category: 'model',
        value: ENV_CANARY,
        choices: [{ value: ENV_CANARY, name: 'Chosen', description: ENV_CANARY }],
      },
    ],
    commands: [ENV_CANARY],
    projectPath: ENV_CANARY,
  })
  assert.deepEqual(summary, {
    title: 'Review',
    createdAt: 1,
    updatedAt: 9,
    turnStartedAt: 3,
    suggestion: '  Next step ',
    contextPercent: 34,
    contextUsed: 344,
    contextSize: 1000,
    context: null,
    usage: null,
    plan: null,
    model: 'Chosen',
    mode: null,
    effort: null,
  })
  for (const usage of [
    { used: 42, size: 1000, pending: true },
    { used: 42, size: 0 },
    { used: -1, size: 1000 },
    { used: 1.5, size: 1000 },
  ]) {
    const info = displayInfo({ config: [], usage })
    assert.equal(info.contextUsed, null)
    assert.equal(info.contextSize, null)
    assert.equal(info.contextPercent, null)
  }
  const measured = displayInfo({
    config: [],
    usage: {
      size: 100,
      used: 0,
      tokens: { total: 0, input: 0, output: 0, thought: -1, cacheRead: 0, cacheWrite: 1.5 },
      cost: { amount: 0, currency: 'USD', source: 'estimated', partial: true, key: ENV_CANARY },
    },
    lastRequest: {
      at: 80,
      input: 0,
      output: null,
      cacheRead: 0,
      cacheWrite: null,
      url: ENV_CANARY,
    },
    context: {
      error: ENV_CANARY,
      loading: false,
      breakdown: {
        used: 4,
        size: 100,
        lists: [ENV_CANARY],
        categories: [{ name: 'Messages', tokens: 4, share: 4, details: ENV_CANARY }],
      },
    },
  })
  assert.equal(measured.contextUsed, 4, 'A report fills the missing live count')
  assert.deepEqual(measured.context, {
    loading: false,
    error: true,
    categories: [{ name: 'Messages', tokens: 4, share: 4, items: [] }],
  })
  const staleReport = displayInfo({
    config: [],
    usage: { used: 6, size: 100 },
    context: {
      key: '4/100',
      breakdown: {
        used: 4,
        size: 100,
        categories: [{ name: 'Messages', tokens: 4, share: 0.04 }],
      },
    },
  })
  assert.equal(staleReport.context.stale, true)
  assert.equal(staleReport.contextUsed, 6)
  assert.equal(staleReport.contextSize, 100)
  const details = (agentId, memory, tools) =>
    displayInfo({
      config: [],
      agentId,
      projectPath: repoRoot,
      context: {
        breakdown: {
          categories: [
            { name: 'Memory files', tokens: 11 },
            { name: 'MCP tools', tokens: 13 },
          ],
          lists: [
            { name: 'Memory Files', items: [memory] },
            { name: 'MCP Tools', items: tools },
          ],
        },
      },
    }).context.categories.map((category) => category.items)
  const memory = { name: 'Project', detail: path.join(repoRoot, 'CLAUDE.md'), tokens: '11' }
  const toolItem = { name: 'mcp__fake__search', detail: 'fake', tokens: '13' }
  assert.deepEqual(details('fake-agent', memory, [toolItem]), [
    [{ name: 'Project', detail: 'CLAUDE.md', tokens: '11' }],
    [toolItem],
  ])
  assert.deepEqual(details('other-agent', memory, [toolItem]), [[], []])
  assert.deepEqual(
    details('fake-agent', { ...memory, detail: path.join(repoRoot, ENV_CANARY, 'CLAUDE.md') }, [
      { ...toolItem, name: ENV_CANARY },
      { ...toolItem, detail: 'run ' + ENV_CANARY },
    ]),
    [[], []],
  )
  assert.deepEqual(
    details('fake-agent', { ...memory, name: ENV_CANARY }, [
      { ...toolItem, tokens: ENV_CANARY },
      { ...toolItem, tokens: '1'.repeat(1000) },
    ]),
    [[], []],
  )
  assert.deepEqual(measured.usage, {
    tokens: { total: 0, input: 0, output: 0, thought: null, cacheRead: 0, cacheWrite: null },
    cost: { amount: 0, currency: 'USD', estimated: true, partial: true },
    lastRequest: { at: 80, input: 0, output: null, cacheRead: 0, cacheWrite: null, ms: null },
  })
  assert.equal(
    displayInfo({
      config: [],
      usage: {
        tokens: { total: -1, input: 0, output: 0 },
        cost: { amount: 1, currency: ENV_CANARY },
      },
      lastRequest: { at: Infinity },
    }).usage,
    null,
  )

  const base = {
    info: summary,
    messages: [{ kind: 'user', text: 'task' }],
    queue: [],
    paused: false,
    running: false,
    more: false,
  }
  assert.equal(diff(base, { ...base, info: { ...summary } }), null)
  const reading = { ...base, info: measured }
  assert.equal(diff(reading, globalThis.structuredClone(reading)), null)
  const ended = globalThis.structuredClone(reading)
  ended.info.usage.lastRequest.output = 0
  assert.deepEqual(diff(reading, ended), { from: 1, messages: [] })
  for (const change of [
    { context: measured.context },
    { usage: measured.usage },
    { title: 'Host title' },
    { mode: 'Ask' },
    { contextPercent: 35 },
    { contextUsed: 343 },
    { contextSize: 1001 },
    { updatedAt: 10 },
    { suggestion: null },
    { turnStartedAt: null },
  ]) {
    assert.deepEqual(diff(base, { ...base, info: { ...summary, ...change } }), {
      from: 1,
      messages: [],
    })
  }
  const ReplicaManager = replica.ReplicaManager ?? replica.default?.ReplicaManager
  const choose = { v: 1, op: 'choose', id: 8, entry: 'e1', request: 'r1', option: 'once' }
  assert.deepEqual(parse(JSON.stringify(choose)), { ok: true, request: choose })
  for (const [change, error] of [
    [{ entry: null }, 'invalid_entry'],
    [{ entry: ENV_CANARY, option: null }, 'invalid_permission_option'],
    [{ request: '' }, 'invalid_permission_request'],
    [{ request: 1 }, 'invalid_permission_request'],
    [{ request: 'a\nb' }, 'invalid_permission_request'],
    [{ option: ' ' }, 'invalid_permission_option'],
    [{ option: 'x'.repeat(257) }, 'invalid_permission_option'],
    [{ option: false }, 'invalid_permission_option'],
    [{ allow: true }, 'unexpected_field'],
    [{ values: { secret: ENV_CANARY } }, 'unexpected_field'],
    [{ op: 'permission', allow: true }, 'unexpected_field'],
    [{ op: 'cancel' }, 'unexpected_field'],
  ]) {
    const outcome = parse(JSON.stringify({ ...choose, ...change }))
    assert.equal(outcome.ok, false)
    assert.equal(outcome.error, error)
    assert.equal(JSON.stringify(outcome).includes(ENV_CANARY), false)
  }

  const always = { id: 'always', name: 'Allow for session', kind: 'allow_always', preferred: true }
  const once = { id: 'once', name: 'Allow once', kind: 'allow_once', description: 'Only this time' }
  const note = { id: 'note', name: 'Send feedback', kind: 'reject_once', note: true }
  const deny = { id: 'no', name: 'Deny', kind: 'reject_once', note: false }
  const never = { id: 'never', name: 'Never', kind: 'reject_always' }
  const options = [always, once, note, deny, never]
  const permission = { requestId: 'r1', options, risk: 'destructive', risky: false }
  const entry = {
    kind: 'tool',
    id: 'e1',
    title: 'Action',
    toolKind: 'execute',
    status: 'pending',
    content: [],
    locations: [],
    question: 'Proceed?',
    permissionResult: null,
    permission: {
      ...permission,
      options: [{ ...always, extra: ENV_CANARY }, ...options.slice(1)],
      autoReview: { trigger: ENV_CANARY },
    },
  }
  const session = {
    id: 's8',
    status: 'awaiting_permission',
    queue: [],
    queuePaused: false,
    config: [],
    title: 'Review',
    createdAt: 5,
    updatedAt: 10,
    usage: null,
  }
  const sent = []
  const frames = []
  const port = {
    async request(method, params) {
      if (method === 'sessions.open') return { session, entries: [entry], seq: 1, older: null }
      if (method === 'permissions.respond') {
        sent.push(params)
        return
      }
      assert.ok(['sessions.watch', 'sessions.show', 'sessions.unwatch'].includes(method))
    },
  }
  const manager = new ReplicaManager({ port, projectPath: repoRoot, emit: (f) => frames.push(f) })
  try {
    await manager.attachNewSession(8, session.id)
    const current = () => frames.at(-1).messages[0]
    const pending = current()
    assert.equal(pending.request, 'r1')
    assert.equal(pending.risk, 'destructive')
    assert.equal(pending.question, 'Proceed?')
    assert.deepEqual(pending.options, options)
    assert.equal(same(pending, globalThis.structuredClone(pending)), true)
    for (const change of [
      { request: 'r2' },
      { question: 'Continue?' },
      { unsupported: true },
      { risk: 'safe' },
      { result: 'allow_always' },
      { answer: 'Changed' },
      { options: options.slice(1) },
    ]) {
      assert.equal(same(pending, { ...pending, ...change }), false)
    }
    for (const change of [
      { id: 'new' },
      { name: 'New' },
      { kind: 'allow_once' },
      { preferred: false },
      { note: true },
      { description: 'changed' },
    ]) {
      const altered = [{ ...always, ...change }, ...options.slice(1)]
      assert.equal(same(pending, { ...pending, options: altered }), false)
    }
    const respond = (choice) => manager.respondPermission(8, entry.id, choice)
    const refuse = (choice, code) => assert.rejects(respond(choice), { code })
    await respond(true)
    await respond(false)
    await respond({ request: 'r1', option: 'never' })
    assert.deepEqual(
      sent,
      ['once', 'no', 'never'].map((optionId) => ({ sessionId: 's8', requestId: 'r1', optionId })),
    )
    let seq = 1
    const update = (changes) =>
      manager.receivePatchBatch({
        sessionId: session.id,
        seq: ++seq,
        patches: [{ op: 'entry.update', id: entry.id, changes }],
      })
    update({ permission: { ...permission, requestId: 'r2' } })
    assert.equal(current().request, 'r2')
    await refuse(choose, 'permission_request_mismatch')
    update({ permission: { requestId: 'r1', options: [always, note, never], risky: false } })
    assert.equal(current().risk, 'safe')
    await refuse(true, 'permission_option_missing')
    await refuse(false, 'permission_option_missing')
    await refuse({ request: 'r1', option: 'note' }, 'permission_unsupported')
    await refuse(choose, 'permission_option_missing')
    update({ permission: { ...permission, options: [{ ...once, note: true }, note] } })
    assert.equal(current().unsupported, true)
    await refuse(true, 'permission_option_missing')
    await refuse(choose, 'permission_unsupported')
    update({ permission: { ...permission, options: [{ ...once, kind: 'unknown' }, deny] } })
    assert.deepEqual(current().options, [deny])
    await refuse(choose, 'permission_unsupported')
    update({ permission: { requestId: 'r1', options: [once, { ...always, id: once.id }] } })
    assert.equal(current().risk, 'risky')
    await refuse(true, 'permission_unsupported')
    await refuse(choose, 'permission_unsupported')
    for (const fields of [
      { questions: [{ question: ENV_CANARY }] },
      { elicitation: { kind: 'form', fields: [{ default: ENV_CANARY }] } },
      { elicitation: { kind: 'url', url: ENV_CANARY } },
    ]) {
      update({ permission: { ...permission, ...fields } })
      assert.equal(current().unsupported, true)
      await refuse(true, 'permission_unsupported')
      await refuse(choose, 'permission_unsupported')
    }
    for (const result of ['allow_once', 'allow_always', 'reject_once', 'reject_always']) {
      update({
        permission: null,
        permissionResult: {
          kind: result,
          optionId: 'id',
          name: 'Selected',
          note: ENV_CANARY,
          fields: [{ value: ENV_CANARY }],
        },
      })
      assert.equal(current().result, result)
      assert.equal(current().answer, 'Selected')
      assert.equal(current().approved, result.startsWith('allow_'))
    }
    for (const result of ['cancelled', 'withdrawn']) {
      update({ permission: null, permissionResult: result })
      assert.equal(current().result, result)
      assert.equal(current().approved, false)
      assert.equal(current().answer, undefined)
      await refuse(choose, 'permission_not_pending')
    }
    assert.equal(sent.length, 3, 'Rejected or stale choices must never reach the host')
    assert.equal(JSON.stringify(frames).includes(ENV_CANARY), false)
  } finally {
    await manager.close()
  }
}

async function verifyReplicaOutOfOrderAndGapRecovery() {
  const replicaModule = await import(pathToFileURL(path.join(outBundleDir, 'replica.cjs')).href)
  const protocolModule = await import(pathToFileURL(path.join(outBundleDir, 'protocol.cjs')).href)
  const ReplicaManager = replicaModule.ReplicaManager ?? replicaModule.default?.ReplicaManager
  const parseAdapterRequest =
    protocolModule.parseAdapterRequest ?? protocolModule.default?.parseAdapterRequest
  assert.equal(typeof ReplicaManager, 'function')
  assert.equal(typeof parseAdapterRequest, 'function')

  const read = { v: 1, op: 'requests', id: 2, token: 10 }
  for (const [invalid, error] of [
    [{ token: -1 }, 'invalid_token'],
    [{ text: PROMPT_CANARY }, 'unexpected_field'],
    [{ raw: true }, 'unexpected_field'],
  ]) {
    assert.deepEqual(parseAdapterRequest(JSON.stringify({ ...read, ...invalid })), {
      ok: false,
      id: 2,
      error,
    })
  }

  const detail = { v: 1, op: 'records', id: 7, token: 0xffff_ffff, turn: 'turn-123' }
  assert.deepEqual(parseAdapterRequest(JSON.stringify(detail)), { ok: true, request: detail })
  for (const [invalid, error] of [
    [{ turn: 'turn-0' }, 'invalid_turn'],
    [{ turn: 'turn-001' }, 'invalid_turn'],
    [{ turn: 'turn-9007199254740992' }, 'invalid_turn'],
    [{ turn: 'turn-1\n' }, 'invalid_turn'],
    [{ turn: ENV_CANARY }, 'invalid_turn'],
    [{ token: -1 }, 'invalid_token'],
    [{ token: 0x100000000 }, 'invalid_token'],
    [{ raw: '123-456' }, 'unexpected_field'],
    [{ full: null }, 'unexpected_field'],
    [{ sessionId: ENV_CANARY }, 'unexpected_field'],
  ]) {
    const parsed = parseAdapterRequest(JSON.stringify({ ...detail, ...invalid }))
    assert.equal(parsed.ok, false)
    assert.equal(parsed.op, 'records')
    assert.equal(parsed.error, error)
    assert.equal(JSON.stringify(parsed).includes(ENV_CANARY), false)
  }

  // Verify token/entry attachment rules in protocol parser.
  assert.deepEqual(
    parseAdapterRequest(
      JSON.stringify({ v: 1, op: 'queue', id: 2, text: '', now: true, token: 9 }),
    ),
    { ok: false, id: 2, token: 9, error: 'empty_text' },
  )
  assert.deepEqual(
    parseAdapterRequest(
      JSON.stringify({ v: 1, op: 'queue', id: 2, text: 'hi', now: true, token: -1 }),
    ),
    { ok: false, id: 2, error: 'invalid_token' },
  )
  assert.deepEqual(
    parseAdapterRequest(JSON.stringify({ v: 1, op: 'unqueue', id: 2, entry: 'q-1', extra: true })),
    { ok: false, id: 2, entry: 'q-1', error: 'unexpected_field' },
  )

  const baseSession = {
    id: 's-gap',
    agentId: 'fake-agent',
    projectPath: repoRoot,
    acpSessionId: 'acp-gap',
    status: 'running',
    title: 'Gap test',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: 1,
    turnStartUsed: null,
    createdAt: 1,
    updatedAt: 1,
    parentId: null,
    origin: 'user',
    subagent: null,
    routine: null,
    queue: [],
    queuePaused: false,
  }

  let resolveOpen
  const openGate = new Promise((resolve) => {
    resolveOpen = resolve
  })
  let snapshotCalls = 0
  const emitted = []
  let clientMessages = []

  const fakePort = {
    async request(method, params) {
      if (
        method === 'sessions.watch' ||
        method === 'sessions.show' ||
        method === 'sessions.unwatch'
      ) {
        return undefined
      }
      if (method === 'sessions.open') {
        return openGate
      }
      if (method === 'sessions.snapshot') {
        snapshotCalls += 1
        assert.equal(params.from, 40, 'Gap snapshot refetch must preserve older cursor via from')
        return {
          session: { ...baseSession, status: 'ready' },
          entries: [
            { kind: 'user', id: 'u1', content: [{ type: 'text', text: 'hello' }] },
            {
              kind: 'agent',
              id: 'a1',
              markdown: 'one two three four',
              attachments: [],
              streaming: false,
            },
          ],
          seq: 5,
          older: 40,
          plan: null,
        }
      }
      throw new Error(`Unexpected RPC ${method}`)
    },
  }

  const manager = new ReplicaManager({
    port: fakePort,
    projectPath: repoRoot,
    emit: (frame) => {
      emitted.push(frame)
      if (frame.op === 'thread') {
        clientMessages = applyThreadFrame(clientMessages, frame)
      }
    },
    batchWindowMs: 5,
  })

  const attachPromise = manager.attachNewSession(0, 's-gap')

  // Out-of-order + duplicate pre-snapshot patches (seq 3, seq 1, seq 2) before open resolves at seq 1.
  manager.receivePatchBatch({
    sessionId: 's-gap',
    seq: 3,
    patches: [{ op: 'entry.appendText', id: 'a1', text: ' three' }],
  })
  manager.receivePatchBatch({
    sessionId: 's-gap',
    seq: 1,
    patches: [{ op: 'entry.appendText', id: 'a1', text: ' duplicate' }],
  })
  manager.receivePatchBatch({
    sessionId: 's-gap',
    seq: 2,
    patches: [{ op: 'entry.appendText', id: 'a1', text: ' two' }],
  })

  resolveOpen({
    session: baseSession,
    entries: [
      { kind: 'user', id: 'u1', content: [{ type: 'text', text: 'hello' }] },
      { kind: 'agent', id: 'a1', markdown: 'one', attachments: [], streaming: true },
    ],
    seq: 1,
    older: 40,
    plan: null,
  })

  await attachPromise
  assert.equal(clientMessages[1]?.text, 'one two three')
  assert.equal(emitted.at(-1)?.more, true)
  assert.deepEqual(emitted.at(-1)?.queue, [])
  assert.equal(emitted.at(-1)?.paused, false)

  // Queue-only patch must emit immediately even with zero message changes.
  const framesBeforeQueueOnly = emitted.length
  manager.receivePatchBatch({
    sessionId: 's-gap',
    seq: 4,
    patches: [
      {
        op: 'session.update',
        changes: {
          queue: [{ id: 'q-1', content: [{ type: 'text', text: 'queued-only' }], at: 2 }],
          queuePaused: true,
        },
      },
    ],
  })
  assert.equal(emitted.length, framesBeforeQueueOnly + 1, 'Queue-only update must push immediately')
  assert.equal(emitted.at(-1)?.from, 2)
  assert.deepEqual(emitted.at(-1)?.messages, [])
  assert.deepEqual(emitted.at(-1)?.queue, [{ entry: 'q-1', text: 'queued-only' }])
  assert.equal(emitted.at(-1)?.paused, true)

  // Inject a sequence gap (seq 6 directly after seq 4, missing seq 5) -> must refetch snapshot.
  manager.receivePatchBatch({
    sessionId: 's-gap',
    seq: 6,
    patches: [{ op: 'session.update', changes: { status: 'ready' } }],
  })
  await delay(30)

  assert.equal(snapshotCalls, 1, 'Expected gap recovery via sessions.snapshot')
  assert.equal(emitted.at(-1)?.from, 1, 'Gap recovery should emit minimal incremental tail')
  assert.equal(clientMessages[1]?.text, 'one two three four')
  assert.equal(emitted.at(-1)?.running, false)
  assert.equal(emitted.at(-1)?.more, true)
  assert.deepEqual(emitted.at(-1)?.queue, [])
  assert.equal(emitted.at(-1)?.paused, false)

  // A global limit update needs no thread RPC or message replay. A late bootstrap result
  // must not overwrite the current status, and a switch away from a plan must clear it.
  const limit = {
    window: 'five_hour',
    label: '5-hour',
    usedPercent: 12.5,
    resetsAt: 12_000,
    state: 'ok',
    observedAt: 100,
    amount: { used: 4, total: 32, unit: 'requests', key: ENV_CANARY },
  }
  const status = {
    id: 'fake-agent',
    account: { kind: 'account', label: 'Trial', email: ENV_CANARY },
    limits: [limit],
    detail: ENV_CANARY,
  }
  manager.receiveAgentStatus(status)
  manager.receiveAgentStatus({ ...status, limits: [] }, true)
  await delay(30)
  const planUpdate = emitted.at(-1)
  assert.equal(planUpdate.from, 2)
  assert.deepEqual(planUpdate.messages, [])
  assert.equal(planUpdate.info.plan.label, 'Trial')
  assert.deepEqual(planUpdate.info.plan.limits[0].amount, { used: 4, total: 32, unit: 'requests' })
  assert.equal(JSON.stringify(planUpdate).includes(ENV_CANARY), false)
  const count = emitted.length
  manager.receiveAgentStatus({ ...status, limits: [{ ...limit, observedAt: 200 }] })
  manager.receiveAgentStatus({ ...status, id: 'other-agent', limits: [] })
  await delay(30)
  assert.equal(emitted.length, count)
  manager.receiveAgentStatus({ ...status, account: { kind: 'api_key', label: ENV_CANARY } })
  await delay(30)
  assert.equal(emitted.at(-1).info.plan, null)
  assert.equal(snapshotCalls, 1)

  await manager.close()
}

async function verifyImmediateEofDuringBuild() {
  const sandboxTmp = mkdtempSync(path.join(os.tmpdir(), 'kettu-preview-eof-tmp-'))
  try {
    const child = spawn(process.execPath, [runScript], {
      cwd: repoRoot,
      env: {
        ...process.env,
        KETTU_PREVIEW_OUT_SUBDIR: verifyOutSubdir,
        TEMP: sandboxTmp,
        TMP: sandboxTmp,
        TMPDIR: sandboxTmp,
      },
      stdio: ['pipe', 'pipe', 'pipe'],
    })
    let stdoutText = ''
    child.stdout.setEncoding('utf8')
    child.stdout.on('data', (chunk) => {
      stdoutText += chunk
    })
    // Close stdin immediately while Vite build is still running.
    child.stdin.end()

    const { code, signal } = await new Promise((resolve, reject) => {
      child.once('error', reject)
      child.once('exit', (c, s) => resolve({ code: c, signal: s }))
    })
    assert.equal(code, 0)
    assert.equal(signal, null)
    for (const line of stdoutText.trim().split('\n').filter(Boolean)) {
      const parsed = JSON.parse(line)
      assert.equal(parsed.v, 1)
    }
    assert.deepEqual(readdirSync(sandboxTmp), [])
  } finally {
    rmSync(sandboxTmp, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
}

async function verifyOutSubdirGuardAndQueueAutoSendNowFailure() {
  // 1. Disallowed `KETTU_PREVIEW_OUT_SUBDIR` values (e.g. `main`, `../x`) must fail fast without touching `out/`.
  for (const invalidSubdir of ['main', 'daemon', 'desktop-preview-', '../desktop-preview']) {
    const child = spawn(process.execPath, [runScript], {
      cwd: repoRoot,
      env: {
        ...process.env,
        KETTU_PREVIEW_OUT_SUBDIR: invalidSubdir,
      },
      stdio: ['pipe', 'pipe', 'pipe'],
    })
    let stdoutText = ''
    child.stdout.setEncoding('utf8')
    child.stdout.on('data', (chunk) => {
      stdoutText += chunk
    })
    child.stdin.end()
    const { code } = await new Promise((resolve, reject) => {
      child.once('error', reject)
      child.once('exit', (c) => resolve({ code: c }))
    })
    assert.equal(code, 1, `Expected exit 1 for disallowed subdir ${invalidSubdir}`)
    assert.deepEqual(JSON.parse(stdoutText.trim()), { v: 1, op: 'error', error: 'build_failed' })
  }

  // 2. Verify pre-acceptance queue rejection carries `token`, whereas post-acceptance auto-`sendNow`
  // failure still keeps single `op: 'queued'` and emits a plain `error` without `token`.
  const hostModule = await import(pathToFileURL(path.join(outBundleDir, 'test-host.cjs')).href)
  const replicaModule = await import(pathToFileURL(path.join(outBundleDir, 'replica.cjs')).href)
  const createRequestProcessor =
    hostModule.createRequestProcessor ?? hostModule.default?.createRequestProcessor
  const ReplicaManager = replicaModule.ReplicaManager ?? replicaModule.default?.ReplicaManager
  assert.equal(typeof createRequestProcessor, 'function')

  const baseSession = {
    id: 's-race',
    agentId: 'fake-agent',
    projectPath: repoRoot,
    acpSessionId: 'acp-race',
    status: 'running',
    title: 'Race test',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: 1,
    turnStartUsed: null,
    createdAt: 1,
    updatedAt: 1,
    parentId: null,
    origin: 'user',
    subagent: null,
    routine: null,
    queue: [],
    queuePaused: false,
  }

  let failQueue = true
  const emitted = []
  const fakePort = {
    async request(method) {
      if (
        method === 'sessions.watch' ||
        method === 'sessions.show' ||
        method === 'sessions.unwatch'
      ) {
        return undefined
      }
      if (method === 'sessions.create') {
        return { id: 's-race' }
      }
      if (method === 'sessions.open') {
        return { session: baseSession, entries: [], seq: 1, older: null, plan: null }
      }
      if (method === 'sessions.modelRequests') {
        return {
          source: 'acp',
          before: null,
          turns: Array.from({ length: 55 }, (_, index) => ({
            prompt: 'password=' + ENV_CANARY,
            requests: [
              {
                id: 'turn-' + index,
                sentAt: index,
                endedAt: index + 4,
                status: 'done',
                stop: null,
                records: 2,
                actions: [],
                tokens: {},
                raw: PROMPT_CANARY,
                sent: [{ label: 'session/prompt', preview: PROMPT_CANARY }],
                received: [{ label: 'error', preview: PROMPT_CANARY, error: true }],
              },
            ],
          })),
        }
      }
      if (method === 'sessions.queue') {
        if (failQueue) {
          throw new Error('pre-accept rejection')
        }
        return { itemId: 'q-race-1' }
      }
      if (method === 'sessions.sendNow') {
        throw new Error('post-accept sendNow failure')
      }
      throw new Error(`Unexpected RPC ${method}`)
    },
  }

  const replicas = new ReplicaManager({
    port: fakePort,
    projectPath: repoRoot,
    emit: (frame) => emitted.push(frame),
  })
  const processor = createRequestProcessor({
    port: fakePort,
    replicas,
    projectPath: repoRoot,
    emit: (frame) => emitted.push(frame),
    isShuttingDown: () => false,
  })

  // Case A: pre-acceptance `sessions.queue` failure -> `op: 'error'` WITH `token`, zero `op: 'queued'`.
  processor.processLine(
    JSON.stringify({ v: 1, op: 'queue', id: 0, text: 'first try', now: true, token: 901 }),
  )
  await processor.drain()
  assert.equal(
    emitted.some((f) => f.op === 'queued' && f.token === 901),
    false,
  )
  assert.deepEqual(
    emitted.find((f) => f.op === 'error' && f.token === 901),
    { v: 1, op: 'error', id: 0, error: 'queue_failed', token: 901 },
  )

  // Case B: `sessions.queue` succeeds (`op: 'queued'` emitted once), then automatic `sendNow` fails -> plain `error` WITHOUT `token`.
  failQueue = false
  emitted.length = 0
  processor.processLine(
    JSON.stringify({ v: 1, op: 'queue', id: 0, text: 'second try', now: true, token: 902 }),
  )
  await processor.drain()
  assert.deepEqual(emitted, [
    { v: 1, op: 'queued', id: 0, token: 902 },
    { v: 1, op: 'error', id: 0, error: 'sendnow_failed' },
  ])

  emitted.length = 0
  processor.processLine(JSON.stringify({ v: 1, op: 'requests', id: 0, token: 902 }))
  await processor.drain()
  assert.equal(emitted.length, 1)
  const page = emitted[0].page
  assert.equal(page.rows.length, 50)
  assert.equal(page.more, true)
  assert.equal(page.rows[0].id, 'turn-5')
  assert.equal(page.rows[0].prompt, 'password=<redacted>')
  assert.equal(page.rows[0].elapsed, 4)
  assert.ok(
    !JSON.stringify(page).includes(ENV_CANARY) && !JSON.stringify(page).includes(PROMPT_CANARY),
  )
  await replicas.close()
}

async function verifyContextRead() {
  const host = await import(pathToFileURL(path.join(outBundleDir, 'test-host.cjs')).href)
  const replica = await import(pathToFileURL(path.join(outBundleDir, 'replica.cjs')).href)
  const createRequestProcessor = host.createRequestProcessor ?? host.default?.createRequestProcessor
  const ReplicaManager = replica.ReplicaManager ?? replica.default?.ReplicaManager
  const calls = []
  const reports = []
  const frames = []
  let closing = false
  const port = {
    async request(method, params) {
      if (['sessions.watch', 'sessions.show', 'sessions.unwatch'].includes(method)) return
      if (method === 'sessions.open') {
        const id = params.sessionId
        return {
          session: {
            id,
            agentId: id === 'external' ? 'other-agent' : 'fake-agent',
            status: 'ready',
            config: [],
            queue: [],
            queuePaused: false,
            usage: null,
          },
          entries: [],
          seq: 1,
          older: null,
          plan: null,
        }
      }
      calls.push([method, params.sessionId])
      if (method === 'sessions.context') {
        return new Promise((resolve, reject) => reports.push({ resolve, reject }))
      }
      if (method === 'sessions.cancel') return
      if (method === 'sessions.queue') return { itemId: 'queued' }
      throw new Error(`Unexpected RPC ${method}`)
    },
  }
  const emit = (frame) => frames.push(frame)
  const replicas = new ReplicaManager({ port, projectPath: repoRoot, emit })
  const processor = createRequestProcessor({
    port,
    replicas,
    projectPath: repoRoot,
    emit,
    isShuttingDown: () => closing,
  })
  await replicas.attachNewSession(1, 'external')
  await replicas.attachNewSession(0, 'current')
  frames.length = 0
  const read = { v: 1, op: 'context', id: 0 }
  const send = (req) => processor.processLine(JSON.stringify(req))
  for (const change of [
    { id: 99 },
    { id: 1 },
    { text: null },
    { token: 42 },
    { path: ENV_CANARY },
  ]) {
    send({ ...read, ...change })
    await delay(0)
    assert.deepEqual(frames.splice(0), [{ ...read, id: change.id ?? 0, failed: true }])
  }
  assert.deepEqual(calls, [])

  // One pending read for both clicks. Cancellation and queue edits must complete first.
  send(read)
  send(read)
  send({ v: 1, op: 'cancel', id: 0 })
  send({ v: 1, op: 'queue', id: 0, text: 'next', now: false, token: 1 })
  await delay(0)
  assert.deepEqual(calls, [
    ['sessions.context', 'current'],
    ['sessions.cancel', 'current'],
    ['sessions.queue', 'current'],
  ])
  assert.deepEqual(frames.splice(0), [{ v: 1, op: 'queued', id: 0, token: 1 }])
  reports[0].reject(new Error(ENV_CANARY))
  await delay(0)
  assert.deepEqual(frames.splice(0), [{ ...read, failed: true }])

  // No stale completion after slot replacement, and no late reply after shutdown.
  send(read)
  await replicas.attachNewSession(0, 'replacement')
  frames.length = 0
  reports[1].resolve({ lists: [ENV_CANARY] })
  await delay(0)
  assert.deepEqual(frames, [])
  send(read)
  assert.deepEqual(calls.at(-1), ['sessions.context', 'replacement'])
  closing = true
  reports[2].reject(new Error(ENV_CANARY))
  await delay(0)
  assert.deepEqual(frames, [])
  await replicas.close()
}

async function verifyRecordReads() {
  const host = await import(pathToFileURL(path.join(outBundleDir, 'test-host.cjs')).href)
  const replica = await import(pathToFileURL(path.join(outBundleDir, 'replica.cjs')).href)
  const createRequestProcessor = host.createRequestProcessor ?? host.default?.createRequestProcessor
  const ReplicaManager = replica.ReplicaManager ?? replica.default?.ReplicaManager
  const calls = []
  const frames = []
  const acpSessionId = 'internal-acp-id'
  const first = {
    jsonrpc: '2.0',
    id: 101,
    method: 'session/prompt',
    params: { sessionId: acpSessionId, prompt: [{ text: ENV_CANARY }] },
  }
  const unknown = {
    jsonrpc: ENV_CANARY,
    method: ENV_CANARY,
    id: ENV_CANARY,
    [ENV_CANARY]: PROMPT_CANARY,
    params: {
      sessionId: acpSessionId,
      [PROMPT_CANARY]: ENV_CANARY,
      update: {
        sessionUpdate: ENV_CANARY,
        kind: ENV_CANARY,
        status: ENV_CANARY,
        toolCallId: ENV_CANARY,
        content: [{ text: PROMPT_CANARY }],
        rawInput: { command: ENV_CANARY },
        title: ENV_CANARY,
        locations: [{ path: ENV_CANARY }],
        _meta: { key: ENV_CANARY },
      },
    },
    result: {
      stopReason: ENV_CANARY,
      usage: {
        inputTokens: 0,
        outputTokens: -1,
        cachedReadTokens: Number.MAX_SAFE_INTEGER + 1,
        thoughtTokens: ENV_CANARY,
        [ENV_CANARY]: PROMPT_CANARY,
      },
    },
    error: { message: ENV_CANARY },
  }
  let records = [first, unknown]
  const turn = (seq, length = records.length) => {
    const id = 'turn-' + seq
    return { id, requests: [{ id, turnId: id, raw: seq + '-' + (seq + length), records: length }] }
  }
  let lookup = () => ({ source: 'acp', turns: [turn(123)] })
  let raw = () => ({ records, folded: true })
  const port = {
    async request(method, params) {
      if (['sessions.watch', 'sessions.show', 'sessions.unwatch'].includes(method)) return
      if (method === 'sessions.open')
        return {
          session: {
            id: params.sessionId,
            acpSessionId,
            agentId: params.sessionId === 'external' ? 'other-agent' : 'fake-agent',
            config: [],
            queue: [],
            queuePaused: false,
            status: 'ready',
            usage: null,
          },
          entries: [],
          seq: 1,
          older: null,
          plan: null,
        }
      calls.push({ method, params })
      if (method === 'sessions.modelRequests') return lookup()
      if (method === 'sessions.modelRequestRaw') return raw()
      if (method === 'sessions.cancel') return
      if (method === 'sessions.queue') return { itemId: 'queued' }
      throw new Error(`Unexpected RPC ${method}`)
    },
  }
  const emit = (frame) => frames.push(frame)
  const replicas = new ReplicaManager({ port, projectPath: repoRoot, emit })
  const processor = createRequestProcessor({
    port,
    replicas,
    projectPath: repoRoot,
    emit,
    isShuttingDown: () => false,
  })
  await replicas.attachNewSession(1, 'external')
  await replicas.attachNewSession(0, 'current')
  frames.length = 0
  const read = { v: 1, op: 'records', id: 0, token: 9, turn: 'turn-123' }
  const send = (req) => processor.processLine(JSON.stringify(req))
  const inspect = async (overrides = {}) => {
    send({ ...read, ...overrides })
    await delay(0)
    assert.equal(frames.length, 1)
    const result = frames.shift()
    assert.equal(result.op, 'records')
    assert.equal(JSON.stringify(result).includes(ENV_CANARY), false)
    assert.equal(JSON.stringify(result).includes(PROMPT_CANARY), false)
    assert.equal(JSON.stringify(result).includes(acpSessionId), false)
    return result
  }
  const failed = { v: 1, op: 'records', id: 0, token: 9, text: null, omitted: 0 }
  for (const change of [
    { id: 99 },
    { id: 1 },
    { raw: '123-125' },
    { full: true },
    { turn: ENV_CANARY },
  ]) {
    assert.deepEqual(await inspect(change), { ...failed, id: change.id ?? 0 })
  }
  assert.deepEqual(calls, [])
  const validLookup = lookup
  const badHandle = turn(123)
  badHandle.requests[0].raw = '124-126'
  for (const page of [
    null,
    { source: 'codex', turns: [turn(123)] },
    { source: 'acp', turns: [badHandle] },
    { source: 'acp', turns: [turn(123), turn(123)] },
    { source: 'acp', turns: Array.from({ length: 51 }, (_, i) => turn(123 + i * 3)) },
  ]) {
    lookup = () => page
    assert.deepEqual(await inspect(), failed)
  }
  assert.ok(calls.every((call) => call.method === 'sessions.modelRequests'))
  calls.length = 0
  lookup = validLookup
  const hidden = '<redacted>'
  const result = await inspect()
  assert.deepEqual(calls, [
    { method: 'sessions.modelRequests', params: { sessionId: 'current' } },
    {
      method: 'sessions.modelRequestRaw',
      params: { sessionId: 'current', raw: '123-125', full: false },
    },
  ])
  assert.deepEqual(JSON.parse(result.text)[1], {
    jsonrpc: hidden,
    id: hidden,
    method: hidden,
    '...': hidden,
    error: hidden,
    params: {
      sessionId: hidden,
      '...': hidden,
      update: {
        sessionUpdate: hidden,
        toolCallId: hidden,
        kind: hidden,
        status: hidden,
        title: hidden,
        content: hidden,
        rawInput: hidden,
        locations: hidden,
        _meta: hidden,
      },
    },
    result: {
      stopReason: hidden,
      usage: {
        inputTokens: 0,
        outputTokens: hidden,
        cachedReadTokens: hidden,
        thoughtTokens: hidden,
        '...': hidden,
      },
    },
  })
  records = [first, { ...unknown, params: { sessionId: 'different-session' } }]
  assert.deepEqual(await inspect(), failed)

  // The tail stays in chronological order and the skipped count is exact at either cap.
  for (const row of [{ jsonrpc: '2.0' }, unknown]) {
    records = [first, ...Array.from({ length: 320 }, (_, i) => ({ ...row, id: i + 1 }))]
    const bounded = await inspect()
    const parsed = JSON.parse(bounded.text)
    assert.equal(parsed.length + bounded.omitted, records.length)
    if (row === unknown) assert.ok(parsed.length > 0 && parsed.length < 160)
    else assert.equal(parsed.length, 160)
    assert.equal(parsed[0].id, bounded.omitted)
    assert.equal(parsed.at(-1).id, 320)
    assert.ok(Buffer.byteLength(bounded.text) <= 64 * 1024)
    assert.ok(bounded.text.split('\n').length <= 4096)
  }

  const pending = []
  raw = () => new Promise((resolve, reject) => pending.push({ resolve, reject }))
  calls.length = 0
  send(read)
  send(read)
  send({ ...read, token: 10 })
  send({ v: 1, op: 'cancel', id: 0 })
  send({ v: 1, op: 'queue', id: 0, text: 'next', now: false, token: 12 })
  await delay(0)
  assert.equal(calls.filter((call) => call.method === 'sessions.modelRequests').length, 1)
  assert.equal(calls.filter((call) => call.method === 'sessions.modelRequestRaw').length, 1)
  assert.ok(calls.some((call) => call.method === 'sessions.cancel'))
  assert.deepEqual(frames.splice(0), [{ v: 1, op: 'queued', id: 0, token: 12 }])
  pending[0].reject(new Error(ENV_CANARY))
  await delay(0)
  assert.deepEqual(frames.splice(0), [failed, { ...failed, token: 10 }])
  send(read)
  await delay(0)
  await replicas.attachNewSession(0, 'replacement')
  frames.length = 0
  pending[1].resolve({ records, folded: false })
  await delay(0)
  assert.deepEqual(frames, [])
  await replicas.close()
}

// Drive both sides of the real host in a temporary profile with an in-process agent.
async function verifyPhoneMessages(LiveClient, { AdapterPort, startTestHost }) {
  const host = await startTestHost({ fakeAs: ['codex'] })
  const frames = []
  const port = new AdapterPort((event) => client.receive(event))
  const client = new LiveClient(port, (frame) => frames.push(frame))
  const messages = () =>
    frames
      .filter((f) => f.op === 'thread' && f.id === 4 && f.epoch === 7)
      .flatMap((f) => f.messages.filter((m) => m.kind === 'user').map((m) => m.text))
  try {
    host.host.connect(port, null)
    const phone = host.connect({ id: 'd'.repeat(32), name: 'Test phone' })
    await port.request('projects.add', { path: host.project })
    await client.start()
    const { id } = await phone.request('sessions.create', {
      agentId: 'codex',
      projectPath: host.project,
      prompt: [{ type: 'text', text: 'Sent on phone' }],
    })
    await phone.untilStatus(id, 'ready')
    const added = frames.find((f) => f.op === 'summary' && f.session.id === id)
    assert.ok(added?.session.handle, 'a phone chat must appear without reloading the catalog')
    assert.ok(!frames.some((f) => f.op === 'thread'))
    client.processLine(JSON.stringify({ v: 1, op: 'open', session: id, id: 4, epoch: 7 }))
    await client.drain()
    assert.deepEqual(messages(), ['Sent on phone'])
    frames.length = 0
    await phone.request('sessions.prompt', {
      sessionId: id,
      content: [{ type: 'text', text: 'Follow-up from phone' }],
    })
    await phone.untilStatus(id, 'ready')
    assert.deepEqual(messages(), ['Follow-up from phone'])
  } finally {
    await client.close()
    port.disconnect()
    await host.stop()
  }
}

try {
  await verifyDesktopDependencies()
  // Keep the first Cargo build outside the cold adapter startup deadline.
  await testKernelDefines()
  await verifyProcessEndToEnd()
  const live = await import(pathToFileURL(path.join(outBundleDir, 'live-client.cjs')).href)
  await verifyLiveAgents(live.LiveAgents ?? live.default?.LiveAgents)
  await verifyLiveClient(live.LiveClient ?? live.default?.LiveClient)
  const services = { ...live.default, ...live }
  const host = await import(pathToFileURL(path.join(outBundleDir, 'test-host.cjs')).href)
  // The preview bundles a no-op Vitest cleanup hook. Restore the shell after the
  // phone fixture isolates HOME so later service checks can find the installed toolchain.
  const shellEnv = { ...process.env }
  try {
    await verifyPhoneMessages(services.LiveClient, { ...host.default, ...host })
  } finally {
    for (const key of Object.keys(process.env)) {
      if (!Object.hasOwn(shellEnv, key)) delete process.env[key]
    }
    Object.assign(process.env, shellEnv)
  }
  await verifyLiveAttachments(services.LiveClient)
  await verifyLiveOptions(services.LiveClient)
  await verifyLivePanels(services.LiveClient, services.LiveMediaGrantStore)
  await verifyLivePermissions(services.LiveClient)
  await verifyLiveProjects(services.LiveClient)
  await verifyLiveSearch(services.SearchService)
  await verifyLiveSessions(services.LiveClient)
  await verifyLiveSettings(services.LiveSettings, services.LiveClient)
  await verifyLiveUsage(services.UsageService)
  await verifyLiveAccount(services.AccountService)
  await verifyLiveFiles(services.FilesService)
  await verifyLiveGit(services.GitService)
  await verifyLiveTerminal(services.TerminalService, services.signInMethods)
  const protocol = await import(pathToFileURL(path.join(outBundleDir, 'protocol.cjs')).href)
  const replica = await import(pathToFileURL(path.join(outBundleDir, 'replica.cjs')).href)
  verifyStreamAppendProtocol({ ...protocol.default, ...protocol })
  await withHostModules(async (load) => {
    verifyReviewEntries((await load('review-entries.ts')).projectReviewEntry)
  })
  await verifyReplicaStreamAppend({ ...replica.default, ...replica })
  await verifySettingsSuites()
  await verifyWorkingDiffProtocol()
  await verifyWorkingDiffFiles()
  await verifySideProtocol()
  await verifySideQueue()
  await verifyPermissionChoices()
  await verifyReplicaOutOfOrderAndGapRecovery()
  await verifyContextRead()
  await verifyRecordReads()
  await verifyOutSubdirGuardAndQueueAutoSendNowFailure()
  await verifyImmediateEofDuringBuild()
  process.stdout.write('preview verify: all checks passed\n')
} finally {
  if (PREVIEW_OUT_SUBDIR_RE.test(verifyOutSubdir)) {
    rmSync(outBundleDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
}
