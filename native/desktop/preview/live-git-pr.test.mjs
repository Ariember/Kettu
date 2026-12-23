// Isolated unit tests for `native/desktop/preview/live-git-pr.ts` PR/reference helpers.
// Run with `node native/desktop/preview/live-git-pr.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

export async function verifyLiveGitPr(mod) {
  const { sanitizeSessionPullRequests, sanitizeReferenceSearchResult } = mod

  // 1. Modern `summary.prs` preserves canonical GitHub PRs, failing flag, dedupes, drops invalid.
  const modern = sanitizeSessionPullRequests({
    prs: [
      {
        url: 'https://github.com/octo/kettu/pull/42?secret=dropme',
        owner: 'octo',
        repo: 'kettu',
        number: 42,
        state: 'open',
        failing: true,
      },
      {
        // Duplicate of #42 must be deduplicated.
        url: 'https://github.com/octo/kettu/pull/42',
        owner: 'octo',
        repo: 'kettu',
        number: 42,
        state: 'draft',
        failing: false,
      },
      {
        // Unknown state degrades to null while keeping valid canonical URL.
        url: 'https://github.com/octo/kettu/pull/43',
        owner: 'octo',
        repo: 'kettu',
        number: 43,
        state: 'mystery',
        failing: false,
      },
      {
        // Invalid owner / non-GitHub URL dropped.
        url: 'https://evil.example/bad/repo/pull/9',
        owner: '-bad',
        repo: 'repo',
        number: 9,
        state: 'open',
        failing: true,
      },
    ],
  })
  assert.deepEqual(modern, [
    {
      url: 'https://github.com/octo/kettu/pull/42',
      owner: 'octo',
      repo: 'kettu',
      number: 42,
      state: 'open',
      failing: true,
    },
    {
      url: 'https://github.com/octo/kettu/pull/43',
      owner: 'octo',
      repo: 'kettu',
      number: 43,
      state: null,
      failing: false,
    },
  ])

  // 2. Legacy single `summary.pr` fallback matches upstream `session-prs.ts`.
  const legacy = sanitizeSessionPullRequests({
    pr: {
      number: 18,
      state: 'merged',
      url: 'https://github.com/octo/kettu/pull/18',
    },
  })
  assert.deepEqual(legacy, [
    {
      url: 'https://github.com/octo/kettu/pull/18',
      owner: 'octo',
      repo: 'kettu',
      number: 18,
      state: 'merged',
      failing: false,
    },
  ])

  // Mismatched number or non-GitHub URL in legacy `summary.pr` returns undefined.
  assert.equal(
    sanitizeSessionPullRequests({
      pr: { number: 18, state: 'open', url: 'https://github.com/octo/kettu/pull/19' },
    }),
    undefined,
  )
  assert.equal(
    sanitizeSessionPullRequests({
      pr: { number: 18, state: 'open', url: 'https://gitlab.com/octo/kettu/-/merge_requests/18' },
    }),
    undefined,
  )
  assert.equal(sanitizeSessionPullRequests({}), undefined)

  // 3. Reference search result sanitizer strips URL query params and validates states.
  const refs = sanitizeReferenceSearchResult({
    kind: 'ok',
    items: [
      {
        kind: 'pull',
        owner: 'octo',
        repo: 'kettu',
        number: 7,
        title: 'Add # picker',
        url: 'https://github.com/octo/kettu/pull/7?token=secret',
        state: 'draft',
        updatedAt: 100,
      },
      {
        kind: 'issue',
        owner: 'octo',
        repo: 'kettu',
        number: 8,
        title: 'Bad state dropped',
        url: 'https://github.com/octo/kettu/issues/8',
        state: 'invalid',
        updatedAt: 99,
      },
    ],
  })
  assert.deepEqual(refs, {
    kind: 'ok',
    items: [
      {
        kind: 'pull',
        owner: 'octo',
        repo: 'kettu',
        number: 7,
        title: 'Add # picker',
        url: 'https://github.com/octo/kettu/pull/7',
        state: 'draft',
        updatedAt: 100,
      },
    ],
  })
}

export async function verifyLiveSummaryPrProtocol(protoMod) {
  const { liveSummary, encodeLiveJsonFrame } = protoMod
  const baseSession = {
    id: 'sess-pr-1',
    agentId: 'codex',
    projectPath: '/work/kettu',
    scratch: false,
    title: 'Fix sidebar PR badge',
    status: 'idle',
    attention: 'none',
    permissionCount: 0,
    createdAt: 1000,
    updatedAt: 2000,
    parentId: null,
    origin: 'user',
    routine: null,
    description: null,
    missing: false,
    branch: 'feat/pr-badge',
    pr: null,
    cache: null,
    model: null,
    pinnedAt: null,
    archivedAt: null,
    acpSessionId: null,
  }

  // 1. Modern `summary.prs` projects sanitized PRs into `liveSummary` and encoded JSON frame.
  const modernWire = liveSummary({
    ...baseSession,
    prs: [
      {
        url: 'https://github.com/octo/kettu/pull/42?token=secret',
        owner: 'octo',
        repo: 'kettu',
        number: 42,
        state: 'open',
        failing: true,
      },
      {
        url: 'https://github.com/octo/kettu/pull/42',
        owner: 'octo',
        repo: 'kettu',
        number: 42,
        state: 'draft',
        failing: false,
      },
      {
        url: 'https://evil.example/octo/kettu/pull/9',
        owner: '-bad',
        repo: 'kettu',
        number: 9,
        state: 'open',
        failing: true,
      },
    ],
  })
  assert.deepEqual(modernWire.prs, [
    {
      url: 'https://github.com/octo/kettu/pull/42',
      owner: 'octo',
      repo: 'kettu',
      number: 42,
      state: 'open',
      failing: true,
    },
  ])
  const encoded = encodeLiveJsonFrame({ v: 1, op: 'summary', session: modernWire }).toString('utf8')
  assert.equal(encoded.includes('token=secret'), false)
  const decoded = JSON.parse(encoded)
  assert.deepEqual(decoded.session.prs, modernWire.prs)

  // 2. Legacy `summary.pr` projects into `prs` when `summary.prs` is absent.
  const legacyWire = liveSummary({
    ...baseSession,
    pr: {
      number: 18,
      state: 'merged',
      url: 'https://github.com/octo/kettu/pull/18',
    },
  })
  assert.deepEqual(legacyWire.prs, [
    {
      url: 'https://github.com/octo/kettu/pull/18',
      owner: 'octo',
      repo: 'kettu',
      number: 18,
      state: 'merged',
      failing: false,
    },
  ])

  // 3. Explicit empty `summary.prs: []` overrides legacy `pr` and omits `prs` from wire summary.
  const clearedWire = liveSummary({
    ...baseSession,
    prs: [],
    pr: {
      number: 18,
      state: 'open',
      url: 'https://github.com/octo/kettu/pull/18',
    },
  })
  assert.equal('prs' in clearedWire, false)

  // 4. Absent PR fields omit `prs` cleanly.
  const plainWire = liveSummary(baseSession)
  assert.equal('prs' in plainWire, false)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const alias = { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') }
  const opts = {
    configFile: false,
    envDir: false,
    resolve: { alias },
    logLevel: 'silent',
  }
  const [{ module }, { module: protoMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-git-pr.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'live-protocol.ts'), opts),
  ])
  await verifyLiveGitPr(module)
  await verifyLiveSummaryPrProtocol(protoMod)
  console.log('Live git PR helper and liveSummary protocol checks passed.')
}
