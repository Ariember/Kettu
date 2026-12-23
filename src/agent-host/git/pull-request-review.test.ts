import { describe, expect, it } from 'vitest'
import type { PullRequestExpectedTarget } from '@shared/agent-host'
import type { GitStatus } from '@shared/git'
import { HostError } from '../errors'
import { createFakeNativeKernel } from '../testing/native-watch'
import { createValidators } from '../validate'
import type { Exec, ExecResult } from './exec'
import { assertPullRequestTarget, parsePullRequestExpectedTarget } from './pull-request-review'
import { createGitService } from './service'

const OID_1 = '1'.repeat(40)
const OID_2 = '2'.repeat(40)
const OID_SHA256 = 'a'.repeat(64)
const REPO = '/mock/repo'
const GIT_DIR = '/mock/repo/.git'
const PR_URL = 'https://github.com/KettuAI/Kettu/pull/9100'

function ok(stdout = ''): ExecResult {
  return { code: 0, stdout, stderr: '', failure: null, message: '' }
}

function fail(stderr = 'git failed'): ExecResult {
  return { code: 1, stdout: '', stderr, failure: null, message: '' }
}

function makeStatus(overrides: Partial<GitStatus> = {}): GitStatus {
  return {
    projectPath: REPO,
    repo: { root: REPO, gitDir: GIT_DIR },
    head: { branch: 'feat/pr-guard', oid: OID_1, detached: false },
    upstream: { name: 'origin/feat/pr-guard', ahead: 0, behind: 0 },
    base: { name: 'origin/main', ahead: 1, behind: 0 },
    changes: {
      staged: 0,
      unstaged: 0,
      untracked: 0,
      conflicted: 0,
      insertions: 0,
      deletions: 0,
    },
    operation: null,
    commits: [],
    remote: {
      name: 'origin',
      url: 'git@github.com:KettuAI/Kettu.git',
      github: { owner: 'KettuAI', repo: 'Kettu' },
      gitlab: null,
    },
    defaultBranch: 'main',
    push: {
      kind: 'remote',
      remote: 'origin',
      github: { owner: 'KettuAI', repo: 'Kettu' },
      gitlab: null,
      branch: 'feat/pr-guard',
      setUpstream: false,
    },
    lastFetchedAt: null,
    updatedAt: 1_700_000_000_000,
    stale: false,
    ...overrides,
  }
}

function makeExpected(
  overrides: Partial<PullRequestExpectedTarget> = {},
): PullRequestExpectedTarget {
  return {
    headBranch: 'feat/pr-guard',
    headOid: OID_1,
    baseRepo: 'KettuAI/Kettu',
    headRepo: 'KettuAI/Kettu',
    headRef: 'feat/pr-guard',
    ...overrides,
  }
}

function createMockPullRequestHarness(options?: {
  branch?: string
  oid?: string
  ahead?: number
  behind?: number
  unpublished?: boolean
  operation?: boolean
  config?: string
  failRefreshAfterInitial?: boolean
}) {
  const ghCalls: string[][] = []
  const logs: Array<{ level: string; message: string }> = []
  let branch = options?.branch ?? 'feat/pr-guard'
  let headOid = options?.oid ?? OID_1
  let ahead = options?.ahead ?? 0
  let behind = options?.behind ?? 0
  let unpublished = options?.unpublished ?? false
  const operation = options?.operation ?? false
  let config =
    options?.config ??
    [
      'remote.origin.url\ngit@github.com:KettuAI/Kettu.git',
      `branch.${branch}.remote\norigin`,
      `branch.${branch}.merge\nrefs/heads/${branch}`,
    ].join('\0') + '\0'
  let statusCalls = 0
  let failRefresh = false

  const exec: Exec = async (file, args) => {
    if (file === 'gh') {
      ghCalls.push([...args])
      if (args[0] === '--version') return ok('gh version 2.60.0 (2025-01-01)\n')
      if (args[0] === 'auth' && args[1] === 'status') return ok('Logged in to github.com\n')
      if (args[0] === 'pr' && args[1] === 'create') return ok(`${PR_URL}\n`)
      if (args[0] === 'pr' && args[1] === 'view') {
        return ok(
          JSON.stringify({
            url: PR_URL,
            number: 9100,
            title: 'Confirm PR target',
            state: 'OPEN',
            isDraft: false,
            headRefName: branch,
            baseRefName: 'main',
            headRefOid: headOid,
            isCrossRepository: false,
            statusCheckRollup: [],
            reviewDecision: null,
            mergeable: 'MERGEABLE',
            updatedAt: '2026-01-01T00:00:00Z',
            author: { login: 'octocat' },
            createdAt: '2026-01-01T00:00:00Z',
            mergedAt: null,
            closedAt: null,
            additions: 1,
            deletions: 0,
            changedFiles: 1,
          }),
        )
      }
      return ok('')
    }

    if (file !== 'git') return ok('')
    const cmd = args[0]
    if (cmd === '--version') return ok('git version 2.47.0\n')
    if (cmd === 'rev-parse') {
      if (args.includes('--show-toplevel')) {
        if (failRefresh) return fail('simulated refresh failure')
        return ok(`${REPO}\n${GIT_DIR}\n${GIT_DIR}\n`)
      }
      return ok(`${headOid}\n`)
    }
    if (cmd === 'status') {
      statusCalls += 1
      if (options?.failRefreshAfterInitial && statusCalls > 1) {
        return fail('simulated refresh failure')
      }
      if (failRefresh) return fail('simulated refresh failure')
      const upstreamLines = unpublished
        ? []
        : [`# branch.upstream origin/${branch}`, `# branch.ab +${ahead} -${behind}`]
      const unmerged = operation ? ['u UU N... 100644 100644 100644 100644 1 1 1 conflict.ts'] : []
      return ok(
        [`# branch.oid ${headOid}`, `# branch.head ${branch}`, ...upstreamLines, ...unmerged].join(
          '\0',
        ) + '\0',
      )
    }
    if (cmd === 'config') return ok(config)
    if (cmd === 'for-each-ref') {
      return ok(
        'refs/remotes/origin/HEAD\x00refs/remotes/origin/main\nrefs/remotes/origin/main\x00\n',
      )
    }
    if (cmd === 'rev-list') {
      if (args.includes('--left-right')) return ok('0\t1\n')
      return ok(`${headOid}\n`)
    }
    if (cmd === 'log') return ok(`${headOid}\x00feat: guard PR target\x001700000000\n`)
    return ok('')
  }

  const service = createGitService(
    {
      env: {},
      log(level, message) {
        logs.push({ level, message })
      },
    },
    {
      exec,
      nativeWatch: createFakeNativeKernel().kernel,
    },
  )

  return {
    service,
    ghCalls,
    logs,
    setBranch(next: string) {
      branch = next
      config =
        [
          'remote.origin.url\ngit@github.com:KettuAI/Kettu.git',
          `branch.${branch}.remote\norigin`,
          `branch.${branch}.merge\nrefs/heads/${branch}`,
        ].join('\0') + '\0'
    },
    setOid(next: string) {
      headOid = next
    },
    setAhead(next: number) {
      ahead = next
    },
    setBehind(next: number) {
      behind = next
    },
    setUnpublished(next: boolean) {
      unpublished = next
    },
    setConfig(next: string) {
      config = next
    },
    setFailRefresh(next: boolean) {
      failRefresh = next
    },
  }
}

describe('parsePullRequestExpectedTarget & RPC validation', () => {
  const validateCreatePr = createValidators('linux')['git.createPullRequest']

  it('keeps legacy git.createPullRequest params without expected intact', () => {
    const parsed = validateCreatePr({
      projectPath: REPO,
      title: 'Add PR guard',
      body: '',
      base: 'main',
      draft: false,
    })
    expect(parsed).toEqual({
      projectPath: REPO,
      title: 'Add PR guard',
      body: '',
      base: 'main',
      draft: false,
    })
    expect('expected' in parsed).toBe(false)
  })

  it('validates expected target fields and normalizes full OIDs to lowercase', () => {
    const parsed = validateCreatePr({
      projectPath: REPO,
      title: 'Add PR guard',
      body: 'Details',
      base: 'main',
      draft: true,
      expected: makeExpected({ headOid: 'A'.repeat(40) }),
    })
    expect(parsed.expected).toEqual(makeExpected({ headOid: 'a'.repeat(40) }))
    expect(
      parsePullRequestExpectedTarget(makeExpected({ headOid: OID_SHA256.toUpperCase() })).headOid,
    ).toBe(OID_SHA256)
  })

  it('rejects malformed expected targets with invalid_params without echoing input', () => {
    const secret = 'canary-branch-secret-9981'
    const badInputs: unknown[] = [
      null,
      'invalid',
      [],
      { ...makeExpected(), extra: secret },
      makeExpected({ headBranch: `-${secret}` }),
      makeExpected({ headBranch: `bad ${secret}` }),
      makeExpected({ headOid: '1234567' }),
      makeExpected({ baseRepo: `${secret}` }),
      makeExpected({ headRepo: `a/b/${secret}` }),
      makeExpected({ headRef: `--${secret}` }),
    ]

    for (const bad of badInputs) {
      let caught: unknown
      try {
        validateCreatePr({
          projectPath: REPO,
          title: 'Add PR guard',
          body: '',
          base: 'main',
          draft: false,
          expected: bad,
        })
      } catch (error) {
        caught = error
      }
      expect(caught).toBeInstanceOf(HostError)
      const err = caught as HostError
      expect(err.code).toBe('invalid_params')
      expect(err.message).not.toContain(secret)
      expect(err.message).not.toContain(';')
    }
  })
})

describe('assertPullRequestTarget', () => {
  it('accepts matching same-repo and fork targets', () => {
    const same = assertPullRequestTarget(makeStatus(), makeExpected())
    expect(same.base).toEqual({ owner: 'KettuAI', repo: 'Kettu' })
    expect(same.to.branch).toBe('feat/pr-guard')
    expect(same.target).toEqual({
      repository: { owner: 'KettuAI', repo: 'Kettu' },
      head: 'feat/pr-guard',
      headOwner: 'KettuAI',
      branch: 'feat/pr-guard',
      crossRepository: false,
    })

    const forkStatus = makeStatus({
      upstream: { name: 'fork/feat-fork', ahead: 0, behind: 0 },
      push: {
        kind: 'remote',
        remote: 'fork',
        github: { owner: 'UserFork', repo: 'Kettu' },
        gitlab: null,
        branch: 'feat-fork',
        setUpstream: false,
      },
    })
    const fork = assertPullRequestTarget(
      forkStatus,
      makeExpected({
        headRepo: 'userfork/kettu',
        baseRepo: 'kettuai/kettu',
        headRef: 'feat-fork',
        headOid: OID_1.toUpperCase(),
      }),
    )
    expect(fork.to.github).toEqual({ owner: 'UserFork', repo: 'Kettu' })
    expect(fork.target).toEqual({
      repository: { owner: 'KettuAI', repo: 'Kettu' },
      head: 'UserFork:feat-fork',
      headOwner: 'UserFork',
      branch: 'feat-fork',
      crossRepository: true,
    })
  })

  it('rejects stale status, active git operations, and detached or unborn HEAD', () => {
    for (const status of [
      makeStatus({ stale: true }),
      makeStatus({ operation: { kind: 'rebase', step: [1, 2] } }),
      makeStatus({ head: { branch: null, oid: OID_1, detached: true } }),
      makeStatus({ head: { branch: 'feat/pr-guard', oid: null, detached: false } }),
    ]) {
      expect(() => assertPullRequestTarget(status, makeExpected())).toThrowError(HostError)
      try {
        assertPullRequestTarget(status, makeExpected())
      } catch (error) {
        expect((error as HostError).code).toBe('conflict')
        expect((error as HostError).message).not.toContain(';')
      }
    }
  })

  it('rejects non-GitHub remotes with existing git.notOnGithub error', () => {
    const gitlabStatus = makeStatus({
      remote: {
        name: 'origin',
        url: 'git@gitlab.com:KettuAI/Kettu.git',
        github: null,
        gitlab: {
          host: 'gitlab.com',
          webOrigin: 'https://gitlab.com',
          glabHost: 'gitlab.com',
          namespace: 'KettuAI',
          repo: 'Kettu',
          projectPath: 'KettuAI/Kettu',
        },
      },
      push: {
        kind: 'remote',
        remote: 'origin',
        github: null,
        gitlab: {
          host: 'gitlab.com',
          webOrigin: 'https://gitlab.com',
          glabHost: 'gitlab.com',
          namespace: 'KettuAI',
          repo: 'Kettu',
          projectPath: 'KettuAI/Kettu',
        },
        branch: 'feat/pr-guard',
        setUpstream: false,
      },
    })
    expect(() => assertPullRequestTarget(gitlabStatus, makeExpected())).toThrow(
      'Push the branch to a GitHub remote first',
    )
  })

  it('rejects unpublished or unsynced upstream states', () => {
    const cases: GitStatus[] = [
      makeStatus({
        upstream: null,
        push: {
          kind: 'remote',
          remote: 'origin',
          github: { owner: 'KettuAI', repo: 'Kettu' },
          gitlab: null,
          branch: 'feat/pr-guard',
          setUpstream: true,
        },
      }),
      makeStatus({ upstream: null }),
      makeStatus({ upstream: { name: 'origin/main', ahead: 0, behind: 0 } }),
      makeStatus({ upstream: { name: 'origin/feat/pr-guard', ahead: 1, behind: 0 } }),
      makeStatus({ upstream: { name: 'origin/feat/pr-guard', ahead: 0, behind: 2 } }),
      makeStatus({ upstream: { name: 'origin/feat/pr-guard', ahead: 1, behind: 1 } }),
    ]
    for (const status of cases) {
      let caught: unknown
      try {
        assertPullRequestTarget(status, makeExpected())
      } catch (error) {
        caught = error
      }
      expect(caught).toBeInstanceOf(HostError)
      expect((caught as HostError).code).toBe('conflict')
    }
  })

  it('rejects drift on every expected field without echoing expected values', () => {
    const driftCases: PullRequestExpectedTarget[] = [
      makeExpected({ headBranch: 'feat/other-canary' }),
      makeExpected({ headOid: OID_2 }),
      makeExpected({ baseRepo: 'OtherOrg/CanaryRepo' }),
      makeExpected({ headRepo: 'OtherFork/CanaryFork' }),
      makeExpected({ headRef: 'remote/other-canary' }),
    ]
    for (const expected of driftCases) {
      let caught: unknown
      try {
        assertPullRequestTarget(makeStatus(), expected)
      } catch (error) {
        caught = error
      }
      expect(caught).toBeInstanceOf(HostError)
      const err = caught as HostError
      expect(err.code).toBe('conflict')
      expect(err.message).not.toContain(';')
      for (const value of Object.values(expected)) {
        expect(err.message).not.toContain(value)
      }
    }
  })
})

describe('createGitService.createPullRequest with mocked exec', () => {
  it('creates PR when refreshed status matches expected and never passes expected to gh', async () => {
    const harness = createMockPullRequestHarness()
    try {
      const pr = await harness.service.createPullRequest(REPO, {
        title: 'Confirm PR target',
        body: 'Checked before create',
        base: 'main',
        draft: false,
        expected: makeExpected(),
      })
      expect(pr.url).toBe(PR_URL)
      const createCall = harness.ghCalls.find((args) => args[0] === 'pr' && args[1] === 'create')
      expect(createCall).toEqual([
        'pr',
        'create',
        '--repo=github.com/KettuAI/Kettu',
        '--head=feat/pr-guard',
        '--base=main',
        '--title=Confirm PR target',
        '--body=Checked before create',
      ])
      expect(JSON.stringify(harness.ghCalls)).not.toContain(OID_1)
      expect(JSON.stringify(harness.logs)).not.toContain(OID_1)
    } finally {
      harness.service.dispose()
    }
  })

  it('rejects drifted, stale, or unsynced targets before calling gh', async () => {
    const harness = createMockPullRequestHarness()
    try {
      await harness.service.status(REPO)

      // Commit drift after user opened confirmation dialog.
      harness.setOid(OID_2)
      await expect(
        harness.service.createPullRequest(REPO, {
          title: 'Confirm PR target',
          body: '',
          base: 'main',
          draft: false,
          expected: makeExpected({ headOid: OID_1 }),
        }),
      ).rejects.toMatchObject({ code: 'conflict' })
      expect(harness.ghCalls).toHaveLength(0)

      // Unpushed commit on matching OID still rejects before gh.
      harness.setOid(OID_1)
      harness.setAhead(1)
      await expect(
        harness.service.createPullRequest(REPO, {
          title: 'Confirm PR target',
          body: '',
          base: 'main',
          draft: false,
          expected: makeExpected({ headOid: OID_1 }),
        }),
      ).rejects.toMatchObject({ code: 'conflict' })
      expect(harness.ghCalls).toHaveLength(0)

      // Refresh failure produces stale status and rejects before gh.
      harness.setAhead(0)
      harness.setFailRefresh(true)
      await expect(
        harness.service.createPullRequest(REPO, {
          title: 'Confirm PR target',
          body: '',
          base: 'main',
          draft: false,
          expected: makeExpected({ headOid: OID_1 }),
        }),
      ).rejects.toMatchObject({ code: 'conflict' })
      expect(harness.ghCalls).toHaveLength(0)
    } finally {
      harness.service.dispose()
    }
  })

  it('rejects non-GitHub remotes without calling gh', async () => {
    const harness = createMockPullRequestHarness({
      config:
        [
          'remote.origin.url\ngit@gitlab.com:KettuAI/Kettu.git',
          'branch.feat/pr-guard.remote\norigin',
          'branch.feat/pr-guard.merge\nrefs/heads/feat/pr-guard',
        ].join('\0') + '\0',
    })
    try {
      await expect(
        harness.service.createPullRequest(REPO, {
          title: 'Confirm PR target',
          body: '',
          base: 'main',
          draft: false,
          expected: makeExpected(),
        }),
      ).rejects.toThrow('Push the branch to a GitHub remote first')
      expect(harness.ghCalls).toHaveLength(0)
    } finally {
      harness.service.dispose()
    }
  })

  it('preserves omitted-expected PR creation while using case-insensitive repo matching', async () => {
    const sameCaseHarness = createMockPullRequestHarness({
      ahead: 2,
      config:
        [
          'remote.origin.url\ngit@github.com:KettuAI/Kettu.git',
          'remote.fork.url\ngit@github.com:kettuai/Kettu.git',
          'branch.feat/pr-guard.remote\norigin',
          'branch.feat/pr-guard.merge\nrefs/heads/feat/pr-guard',
          'branch.feat/pr-guard.pushremote\nfork',
        ].join('\0') + '\0',
    })
    const forkHarness = createMockPullRequestHarness({
      ahead: 2,
      config:
        [
          'remote.origin.url\ngit@github.com:KettuAI/Kettu.git',
          'remote.fork.url\ngit@github.com:UserFork/Kettu.git',
          'branch.feat/pr-guard.remote\norigin',
          'branch.feat/pr-guard.merge\nrefs/heads/feat/pr-guard',
          'branch.feat/pr-guard.pushremote\nfork',
        ].join('\0') + '\0',
    })
    try {
      const sameRepoPr = await sameCaseHarness.service.createPullRequest(REPO, {
        title: 'Legacy PR call',
        body: '',
        base: 'main',
        draft: false,
      })
      expect(sameRepoPr.url).toBe(PR_URL)
      const sameRepoCreate = sameCaseHarness.ghCalls.find(
        (args) => args[0] === 'pr' && args[1] === 'create',
      )
      expect(sameRepoCreate).toContain('--repo=github.com/KettuAI/Kettu')
      expect(sameRepoCreate).toContain('--head=feat/pr-guard')

      const forkPr = await forkHarness.service.createPullRequest(REPO, {
        title: 'Fork PR call',
        body: '',
        base: 'main',
        draft: false,
      })
      expect(forkPr.url).toBe(PR_URL)
      const forkCreate = forkHarness.ghCalls.find(
        (args) => args[0] === 'pr' && args[1] === 'create',
      )
      expect(forkCreate).toContain('--repo=github.com/KettuAI/Kettu')
      expect(forkCreate).toContain('--head=UserFork:feat/pr-guard')
    } finally {
      await Promise.all([sameCaseHarness.service.dispose(), forkHarness.service.dispose()])
    }
  })
})
