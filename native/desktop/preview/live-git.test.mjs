// No filesystem or Git operations. All host calls are recorded by this test double.
import assert from 'node:assert/strict'
import { log } from 'node:console'
import path from 'node:path'
import { runnerImport } from 'vite'

const runnerOptions = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}

export async function verifyLiveGit(GitService) {
  const project = '/registered'
  const other = '/another'
  const worktreeSubdir = '/registered/.kettu/worktrees/feat-a/packages/app'
  const privateField = 'private-host-field'
  const oid = 'a'.repeat(40)
  const graphOid = 'b'.repeat(40)
  const stashOid = 'c'.repeat(40)
  const otherStashOid = 'd'.repeat(40)
  const file = (path, status = 'modified', oldPath = null) => ({
    path,
    oldPath,
    status,
    insertions: 1,
    deletions: 1,
    extra: privateField,
  })
  const status = {
    repo: { root: project, gitDir: privateField },
    head: { branch: 'main', oid, detached: false },
    defaultBranch: 'main',
    upstream: { name: 'origin/main', ahead: 3, behind: 2, extra: privateField },
    changes: { staged: 0, unstaged: 0, untracked: 0, conflicted: 0, insertions: 3, deletions: 2 },
    remote: { url: privateField },
    commits: [{ oid, subject: 'save', pushed: false, extra: privateField }],
    operation: null,
    stale: false,
    updatedAt: 1,
  }
  const changes = [
    file('new.txt', 'renamed', 'old.txt'),
    file('other.txt'),
    file('unmerged.txt', 'conflicted'),
    file('../escape'),
    file('.git/config'),
    file('nested/'),
    file('invalid.txt', 'renamed', '../old.txt'),
  ]
  const calls = []
  const events = []
  let current = status
  let content = { oldText: 'unchanged\nbefore\n', newText: 'unchanged\nafter\n' }
  let failure
  let switchError
  let stashList = [
    {
      index: 0,
      ref: 'stash@{0}',
      oid: stashOid,
      branch: 'main',
      message: 'wip',
      createdAt: 1700000000000,
      extra: privateField,
    },
  ]
  let currentPr = null
  let toolsState = {
    git: { found: true, version: '2.45.0' },
    gh: { state: 'ready', version: '2.60.0', account: privateField },
    glab: {
      state: 'ready',
      version: '1.40.0',
      hosts: { 'gitlab.example.com': { state: 'ready', account: privateField } },
    },
  }
  let createPrHandler
  let branchFixtures
  let worktreeSettings = {
    branchTemplate: 'kettu/{slug}',
    copy: [],
    setup: null,
    waitForSetup: true,
    defaultWorkspace: 'inherit',
  }
  let editDuringLoad = false
  const rowWorkspaces = new Map([
    [7, new Set([project, other])],
    [8, new Set([project])],
    [9, new Set([worktreeSubdir])],
  ])
  let detachDuringLoad = false
  const service = new GitService({
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (failure === method) throw new Error(privateField)
        switch (method) {
          case 'git.status':
            return { ...current, projectPath: params.projectPath }
          case 'git.changes':
            if (editDuringLoad) {
              service.receive({
                type: 'git.changed',
                status: { ...current, projectPath: project, updatedAt: 3 },
              })
            }
            if (detachDuringLoad) {
              rowWorkspaces.delete(9)
            }
            return changes
          case 'git.branches':
            return (
              branchFixtures ?? {
                branches: [
                  { name: 'main', current: true, oid, committedAt: 1000, worktree: null },
                  { name: 'feature', current: false, oid, committedAt: 2000, worktree: null },
                  { name: 'busy', current: false, oid, committedAt: 3000, worktree: privateField },
                ],
                remoteBranches: [{ name: 'origin/feature', oid, committedAt: 1500 }],
                remotes: [{ url: privateField }],
              }
            )
          case 'projects.worktreeSettings':
            return { ...worktreeSettings }
          case 'projects.setWorktreeSettings':
            worktreeSettings = { ...params.settings }
            return
          case 'git.commit':
            return {
              oid: params.oid,
              subject: params.oid === graphOid ? 'graph commit' : 'save',
              body: 'details body',
              authorName: 'A',
              authorEmail: privateField,
              authoredAt: 1700000000000,
              files: [file(params.oid === graphOid ? 'graph.txt' : 'historical.txt')],
            }
          case 'git.graph':
            return {
              commits: [
                {
                  oid: graphOid,
                  shortOid: graphOid.slice(0, 7),
                  parents: [oid],
                  subject: 'graph commit',
                  authorName: 'Graph Author',
                  authorEmail: privateField,
                  authoredAt: 1700000000000,
                  refs: [{ name: 'main', kind: 'local', current: true, extra: privateField }],
                },
              ],
              headOid: graphOid,
              currentBranch: 'main',
              detached: false,
              hasMore: true,
              nextSkip: (params.skip ?? 0) + 1,
            }
          case 'git.stashes':
            return stashList
          case 'git.stashPush':
            return { status: current, log: privateField }
          case 'git.stashApply':
            return { status: current, log: privateField }
          case 'git.fetch':
            return { status: current, log: privateField }
          case 'git.pull':
            return { status: current, log: privateField }
          case 'git.push':
            return { status: current, log: privateField }
          case 'git.tools':
            return toolsState
          case 'git.currentPullRequest':
            return currentPr
          case 'git.createPullRequest':
            if (createPrHandler) return await createPrHandler(params)
            return assert.fail('Unexpected git.createPullRequest')
          case 'git.fileDiff':
            return { path: params.path, ...content }
          case 'git.commitChanges':
            return { status, log: privateField }
          case 'git.switchBranch':
            if (switchError) throw switchError
            return {
              status: { ...status, head: { ...status.head, branch: params.branch } },
              log: privateField,
            }
          case 'git.unwatch':
            return
          default:
            assert.fail('Unexpected host request')
        }
      },
    },
    project(path) {
      if (path !== project && path !== other) throw new Error(privateField)
      return path
    },
    workspace(id, path) {
      const allowed = rowWorkspaces.get(id)
      if (!allowed || typeof path !== 'string' || !allowed.has(path)) {
        throw new Error(privateField)
      }
      return path
    },
    emit: (id, data) => events.push([id, data]),
  })
  let token = 0
  const send = async (data, id = 7) => {
    const result = await service.handle(id, ++token, data)
    assert(!JSON.stringify(result).includes(privateField))
    return result
  }
  const load = () => send({ action: 'status', project })
  await assert.rejects(service.handle(7, 0, { action: 'status', project }), {
    code: 'invalid_request',
  })
  const invalid = (req, id) => assert.rejects(send(req, id), { code: 'invalid_request' })
  const count = (method) => calls.filter(([name]) => method === name).length
  const snapshot = await load()
  assert.equal(snapshot.kind, 'repo')
  assert.equal(snapshot.branch, 'main')
  assert.equal(snapshot.upstream.ahead, 3)
  assert.equal(snapshot.omitted, 4)
  assert.deepEqual(
    snapshot.files.map((f) => f.path),
    ['new.txt', 'other.txt', 'unmerged.txt'],
  )
  assert.deepEqual(
    calls.map((c) => c[0]),
    ['git.status', 'git.changes'],
  )
  const version = token
  const diff = { project, version, action: 'diff', path: 'new.txt', oid: null }
  const commit = {
    project,
    version,
    action: 'commit',
    message: '  update  ',
    paths: ['new.txt'],
    confirmed: true,
  }
  const change = { project, version, action: 'switch', branch: 'feature', confirmed: true }
  for (const req of [
    null,
    [],
    { action: 'git.commitChanges', project },
    { action: 'status', project, watcher: 'custom' },
    { ...diff, version: 0 },
    { ...diff, project: other },
    { ...diff, oldPath: 'secret' },
    { ...diff, path: '../file' },
    { ...diff, path: 'C:\\file' },
    { ...diff, path: 'x/.git/config' },
    { ...diff, path: 'untouched.txt' },
    { ...diff, oid },
    { ...diff, path: 'new.txt\0' },
    { ...commit, paths: [] },
    { ...commit, paths: ['other.txt', 'other.txt'] },
    { ...commit, paths: ['../escape'] },
    { ...commit, paths: ['unmerged.txt'] },
    { ...commit, paths: ['new.txt', 'untouched.txt'] },
    { ...commit, paths: Array(1001).fill('new.txt') },
    { ...commit, message: '\t\n ' },
    { ...commit, message: '\ud800' },
    { ...commit, message: 'bad\0' },
    { ...commit, message: 'a'.repeat(65_537) },
    { ...commit, message: 'token=hidden-test-value' },
    { ...commit, confirmed: false },
    { ...commit, confirmed: 1 },
    { ...commit, push: true },
    change,
    { project, version, action: 'details', oid: 'HEAD' },
  ])
    await invalid(req)
  await invalid(commit, 8)
  await assert.rejects(send({ action: 'status', project: '/unregistered' }), {
    code: 'request_failed',
  })
  assert.equal(calls.length, 2)
  const preview = await send(diff)
  assert.deepEqual(preview.rows, [
    [1, 1, 'unchanged'],
    [2, null, 'before'],
    [null, 2, 'after'],
  ])
  assert.deepEqual(calls.at(-1), [
    'git.fileDiff',
    { projectPath: project, path: 'new.txt', oldPath: 'old.txt', ref: null },
  ])
  const details = await send({ project, version, action: 'details', oid })
  assert.equal(details.author, 'A')
  await invalid({ ...diff, oid })
  await send({ ...diff, oid, path: 'historical.txt' })
  assert.equal(calls.at(-1)[1].ref, oid)
  for (const [input, kind] of [
    [{ binary: true }, 'binary'],
    [{ tooLarge: true }, 'large'],
    [{ oldText: 'a', newText: 'a' }, 'renamed'],
    [{ oldText: '', newText: null }, 'emptyDeleted'],
    [{ oldText: null, newText: '' }, 'emptyAdded'],
    [{ oldText: 'token=hidden1', newText: 'token=hidden2' }, 'masked'],
    [{ oldText: 'a', newText: 'b'.repeat(200_001) }, 'large'],
  ]) {
    content = input
    assert.equal((await send(diff)).kind, kind)
  }
  content = {
    oldText: null,
    newText: '-----BEGIN PRIVATE KEY-----\n' + privateField + '\n-----END PRIVATE KEY-----\nfile\n',
  }
  assert.equal((await send(diff)).masked, true)
  content = { oldText: null, newText: 'x\n'.repeat(220) }
  const clipped = await send(diff)
  assert.equal(clipped.truncated, true)
  assert.equal(clipped.rows.length, 200)
  content = { oldText: 'a\n'.repeat(500) + 'x\n', newText: 'a\n'.repeat(500) + 'y\n' }
  assert.deepEqual((await send(diff)).rows.at(-1), [null, 501, 'y'])
  failure = 'git.fileDiff'
  await assert.rejects(send(diff), { code: 'request_failed', message: 'request_failed' })
  failure = undefined
  const { branches } = await send({ project, version, action: 'branches' })
  assert.deepEqual(
    branches.map((b) => b.selectable),
    [false, true, false, false],
  )
  for (const branch of ['main', 'busy', 'origin/feature', '--force', 'missing'])
    await invalid({ ...change, branch })
  await invalid({ ...change, confirmed: false })
  assert.equal(count('git.switchBranch'), 0)
  assert.equal(count('git.commitChanges'), 0)
  changes[0].path = 'moved.txt'
  await assert.rejects(send(commit), { code: 'operation_restricted' })
  assert.equal(count('git.commitChanges'), 0)
  changes[0].path = 'new.txt'
  await invalid(commit)
  await load()
  commit.version = token
  assert.deepEqual(await send(commit), { kind: 'done' })
  assert.deepEqual(calls.at(-1), [
    'git.commitChanges',
    { projectPath: project, message: 'update', paths: ['new.txt'] },
  ])
  await invalid(commit)
  assert.equal(count('git.commitChanges'), 1)
  await load()
  change.version = token
  await send({ action: 'branches', project, version: token })
  assert.deepEqual(await send(change), { kind: 'done' })
  assert.deepEqual(calls.at(-1), [
    'git.switchBranch',
    { projectPath: project, branch: 'feature', create: false },
  ])
  await load()
  commit.version = token
  current = { ...status, head: { ...status.head, branch: 'changed' } }
  await assert.rejects(send(commit), { code: 'operation_restricted' })
  current = { ...status, operation: { kind: 'rebase' } }
  await load()
  await assert.rejects(send({ ...commit, version: token }), { code: 'operation_restricted' })
  assert.equal(count('git.commitChanges'), 1)
  current = status
  await load()
  const eventVersion = token
  service.receive({ type: 'git.changed', status: { ...status, projectPath: other, updatedAt: 2 } })
  assert.deepEqual(events, [])
  service.receive({
    type: 'git.changed',
    status: { ...status, projectPath: project, updatedAt: 2 },
  })
  assert.deepEqual(events, [[7, { action: 'changed', project, version: eventVersion }]])
  await invalid({ ...commit, version: eventVersion })
  editDuringLoad = true
  assert.deepEqual(await load(), { kind: 'stale' })
  assert.deepEqual(events.at(-1), [7, { action: 'changed', project, version: token }])
  await invalid({ ...commit, version: token })
  editDuringLoad = false
  failure = 'git.changes'
  await assert.rejects(load(), { code: 'request_failed', message: 'request_failed' })
  await invalid({ ...diff, version: token })
  failure = undefined
  await load()
  const failedCommit = { ...commit, version: token }
  failure = 'git.commitChanges'
  await assert.rejects(send(failedCommit), { code: 'request_failed', message: 'request_failed' })
  failure = undefined
  await invalid(failedCommit)
  assert.equal(count('git.commitChanges'), 2)
  current = { ...status, stale: true }
  assert.deepEqual(await load(), { kind: 'stale' })
  current = { ...status, repo: null }
  assert.deepEqual(await load(), { kind: 'empty' })
  assert.deepEqual(await send({ action: 'status', project: other }), { kind: 'empty' })

  // Composer workspace actions: status, branches, switch (success + dirty failure), template save.
  current = status
  const ws = await send({ action: 'workspace', project })
  assert.equal(ws.kind, 'repo')
  assert.equal(ws.branch, 'main')
  assert.equal(ws.oid, oid)
  assert.equal(ws.branchTemplate, 'kettu/{slug}')
  assert.equal(ws.defaultWorkspace, 'inherit')
  assert.equal(ws.templateFailed, false)
  const wsBranches = await send({ action: 'workspaceBranches', project })
  assert.deepEqual(
    wsBranches.branches.map((b) => [b.name, b.inWorktree]),
    [
      ['main', false],
      ['feature', false],
      ['busy', true],
    ],
  )
  assert.deepEqual(
    wsBranches.remoteBranches.map((b) => b.name),
    ['origin/feature'],
  )
  const switched = await send({
    action: 'workspaceSwitch',
    project,
    branch: 'feat/new',
    create: true,
  })
  assert.equal(switched.ok, true)
  assert.equal(switched.branch, 'feat/new')
  switchError = new Error(
    'Your local changes to the following files would be overwritten: ' + privateField,
  )
  const blocked = await send({
    action: 'workspaceSwitch',
    project,
    branch: 'feature',
    create: false,
  })
  assert.deepEqual(blocked, { ok: false, kind: 'localChanges', suggestWorktree: true })
  switchError = undefined
  await invalid({ action: 'workspaceSwitch', project, branch: '-bad', create: false })
  const savedTpl = await send({
    action: 'workspaceTemplate',
    project,
    branchTemplate: 'dev/{slug}',
  })
  assert.deepEqual(savedTpl, { branchTemplate: 'dev/{slug}' })
  assert.equal(worktreeSettings.branchTemplate, 'dev/{slug}')
  await invalid({ action: 'workspaceTemplate', project, branchTemplate: 'bad/{unknown}' })
  events.length = 0
  service.receive({
    type: 'git.changed',
    status: { ...status, projectPath: project, updatedAt: 99 },
  })
  assert.deepEqual(events, [[7, { action: 'workspaceChanged', project }]])

  assert.equal(count('git.commitChanges'), 2)
  assert.equal(count('git.switchBranch'), 3)

  // Extended live Git features: history graph + commit navigation, stash push/apply,
  // confirmed fetch/pull/push, and read-only PR view.
  const remoteStatus = {
    ...status,
    changes: { staged: 1, unstaged: 0, untracked: 1, conflicted: 0, insertions: 3, deletions: 2 },
    upstream: { name: 'origin/main', ahead: 0, behind: 2, extra: privateField },
    remote: {
      name: 'origin',
      url: privateField,
      github: { owner: 'octo', repo: 'kettu' },
    },
    push: {
      kind: 'remote',
      remote: 'origin',
      branch: 'main',
      setUpstream: false,
      github: { owner: 'octo', repo: 'kettu' },
    },
    lastFetchedAt: 1700000001000,
  }
  current = remoteStatus
  const extSnap = await load()
  const extVer = token
  assert.deepEqual(extSnap.remote, { name: 'origin', provider: 'github' })
  assert.deepEqual(extSnap.push, {
    kind: 'remote',
    remote: 'origin',
    branch: 'main',
    setUpstream: false,
    allowed: true,
  })
  assert.equal(extSnap.tracked, 1)
  assert.equal(extSnap.untracked, 1)

  // Disallowed destructive / external publish actions remain rejected.
  for (const badAction of [
    { action: 'discard', project, version: extVer, confirmed: true, paths: ['new.txt'] },
    { action: 'stashDrop', project, version: extVer, confirmed: true, ref: 'stash@{0}' },
    { action: 'publish', project, version: extVer, confirmed: true },
    { action: 'createPullRequest', project, version: extVer, confirmed: true },
    { action: 'graph', project, version: extVer, limit: 0, skip: 0 },
    { action: 'graph', project, version: extVer, limit: 201, skip: 0 },
    { action: 'graph', project, version: extVer, limit: 20, skip: -1 },
    { action: 'details', project, version: extVer, oid: graphOid },
  ]) {
    await invalid(badAction)
  }

  // History graph loads commits, omits authorEmail, and grants details/diff capability for graphOid.
  const graphPage = await send({ action: 'graph', project, version: extVer, limit: 50, skip: 0 })
  assert.equal(graphPage.commits.length, 1)
  assert.equal(graphPage.commits[0].oid, graphOid)
  assert.equal(graphPage.commits[0].author, 'Graph Author')
  assert.equal('authorEmail' in graphPage.commits[0], false)
  assert.equal(graphPage.hasMore, true)
  assert.equal(graphPage.nextSkip, 1)
  const graphDetails = await send({ action: 'details', project, version: extVer, oid: graphOid })
  assert.equal(graphDetails.subject, 'graph commit')
  assert.equal(graphDetails.body, 'details body')
  const graphDiff = await send({
    action: 'diff',
    project,
    version: extVer,
    oid: graphOid,
    path: 'graph.txt',
  })
  assert.equal(graphDiff.kind, 'text')

  // Stash list, push (confirmed), and apply (confirmed + OID re-verification).
  const stashes = await send({ action: 'stashes', project, version: extVer })
  assert.equal(stashes.entries.length, 1)
  assert.equal(stashes.entries[0].ref, 'stash@{0}')
  await invalid({
    action: 'stashPush',
    project,
    version: extVer,
    confirmed: false,
    message: 'note',
    includeUntracked: false,
  })
  await invalid({
    action: 'stashPush',
    project,
    version: extVer,
    confirmed: true,
    message: 'token=hidden-secret',
    includeUntracked: false,
  })
  await invalid({
    action: 'stashApply',
    project,
    version: extVer,
    confirmed: true,
    ref: 'stash@{0}',
    oid: otherStashOid,
  })
  assert.deepEqual(
    await send({
      action: 'stashPush',
      project,
      version: extVer,
      confirmed: true,
      message: '  save wip  ',
      includeUntracked: true,
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.stashPush',
    { projectPath: project, message: 'save wip', includeUntracked: true },
  ])

  // Stash apply fails preflight if stash@{0} shifted to another OID before execution.
  await load()
  const stashVer1 = token
  await send({ action: 'stashes', project, version: stashVer1 })
  stashList = [{ ...stashList[0], oid: otherStashOid }]
  await assert.rejects(
    send({
      action: 'stashApply',
      project,
      version: stashVer1,
      confirmed: true,
      ref: 'stash@{0}',
      oid: stashOid,
    }),
    { code: 'operation_restricted' },
  )
  assert.equal(count('git.stashApply'), 0)

  // Stash apply succeeds when preflight matches current stash OID.
  stashList = [{ ...stashList[0], oid: stashOid }]
  await load()
  const stashVer2 = token
  await send({ action: 'stashes', project, version: stashVer2 })
  assert.deepEqual(
    await send({
      action: 'stashApply',
      project,
      version: stashVer2,
      confirmed: true,
      ref: 'stash@{0}',
      oid: stashOid,
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.stashApply',
    { projectPath: project, ref: 'stash@{0}', oid: stashOid },
  ])

  // Remote fetch, pull, and push require confirmation and preflight verification.
  await load()
  const fetchVer = token
  await invalid({ action: 'fetch', project, version: fetchVer, confirmed: false, remote: 'origin' })
  assert.deepEqual(
    await send({ action: 'fetch', project, version: fetchVer, confirmed: true, remote: 'origin' }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), ['git.fetch', { projectPath: project }])

  // Behind branch can pull, but cannot push (no force push).
  await load()
  const syncVer = token
  await assert.rejects(
    send({
      action: 'push',
      project,
      version: syncVer,
      confirmed: true,
      remote: 'origin',
      branch: 'main',
    }),
    { code: 'operation_restricted' },
  )
  assert.equal(count('git.push'), 0)
  assert.deepEqual(
    await send({
      action: 'pull',
      project,
      version: syncVer,
      confirmed: true,
      upstream: 'origin/main',
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), ['git.pull', { projectPath: project }])

  // Ahead-only branch can push with confirmation; diverged branch cannot pull.
  current = {
    ...remoteStatus,
    upstream: { name: 'origin/main', ahead: 2, behind: 0 },
  }
  await load()
  const pushVer = token
  assert.deepEqual(
    await send({
      action: 'push',
      project,
      version: pushVer,
      confirmed: true,
      remote: 'origin',
      branch: 'main',
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.push',
    { projectPath: project, remote: 'origin', branch: 'main' },
  ])

  current = {
    ...remoteStatus,
    upstream: { name: 'origin/main', ahead: 1, behind: 1 },
  }
  await load()
  const divVer = token
  await assert.rejects(
    send({
      action: 'pull',
      project,
      version: divVer,
      confirmed: true,
      upstream: 'origin/main',
    }),
    { code: 'operation_restricted' },
  )

  // Preflight aborts push if target changed and aborts fetch if branch changed.
  const pushCountBefore = count('git.push')
  current = {
    ...remoteStatus,
    upstream: { name: 'origin/main', ahead: 1, behind: 0 },
  }
  await load()
  const stalePushVer = token
  current = {
    ...current,
    push: { ...remoteStatus.push, branch: 'release' },
  }
  await assert.rejects(
    send({
      action: 'push',
      project,
      version: stalePushVer,
      confirmed: true,
      remote: 'origin',
      branch: 'main',
    }),
    { code: 'operation_restricted' },
  )
  assert.equal(count('git.push'), pushCountBefore)

  const fetchCountBefore = count('git.fetch')
  current = remoteStatus
  await load()
  const staleFetchVer = token
  current = { ...remoteStatus, head: { ...remoteStatus.head, branch: 'other-branch' } }
  await assert.rejects(
    send({
      action: 'fetch',
      project,
      version: staleFetchVer,
      confirmed: true,
      remote: 'origin',
    }),
    { code: 'operation_restricted' },
  )
  assert.equal(count('git.fetch'), fetchCountBefore)

  // W19-PR-G: tool state, canonical URL copy, merged/closed checks stripping,
  // GitHub PR form readiness, single-use confirm token, preflight & uncertain outcome.
  current = remoteStatus
  await load()
  const prVer = token
  const prNoneBehind = await send({ action: 'pr', project, version: prVer })
  assert.equal(prNoneBehind.kind, 'none')
  assert.equal(prNoneBehind.provider, 'github')
  assert.equal(prNoneBehind.canCreate, false)
  assert.equal(prNoneBehind.blockReason, 'outOfSync')
  assert.equal(prNoneBehind.confirmToken, null)

  // gh signed-out / not-installed returns toolUnavailable without querying currentPullRequest.
  const prCallsBeforeTools = count('git.currentPullRequest')
  toolsState = {
    ...toolsState,
    gh: { state: 'signed-out', version: '2.60.0', account: privateField },
  }
  const signedOutView = await send({ action: 'pr', project, version: prVer })
  assert.deepEqual(signedOutView, {
    kind: 'toolUnavailable',
    provider: 'github',
    state: 'signedOut',
    loginCommand: 'gh auth login',
  })
  toolsState = { ...toolsState, gh: { state: 'not-installed', version: null, account: null } }
  const missingGhView = await send({ action: 'pr', project, version: prVer })
  assert.deepEqual(missingGhView, {
    kind: 'toolUnavailable',
    provider: 'github',
    state: 'notInstalled',
    loginCommand: 'gh auth login',
  })
  assert.equal(count('git.currentPullRequest'), prCallsBeforeTools)
  toolsState = { ...toolsState, gh: { state: 'ready', version: '2.60.0', account: privateField } }

  // GitLab signed-out uses per-host glab state and read-only none when ready.
  const gitlabRemote = {
    name: 'origin',
    url: privateField,
    github: null,
    gitlab: {
      host: 'gitlab.example.com',
      webOrigin: 'https://gitlab.example.com',
      glabHost: 'gitlab.example.com',
      namespace: 'team',
      repo: 'kettu',
      projectPath: 'team/kettu',
    },
  }
  current = { ...remoteStatus, remote: gitlabRemote, push: null }
  await load()
  const glVer = token
  toolsState = {
    ...toolsState,
    glab: {
      state: 'ready',
      version: '1.40.0',
      hosts: { 'gitlab.example.com': { state: 'signed-out', account: privateField } },
    },
  }
  assert.deepEqual(await send({ action: 'pr', project, version: glVer }), {
    kind: 'toolUnavailable',
    provider: 'gitlab',
    state: 'signedOut',
    loginCommand: 'glab auth login --hostname gitlab.example.com',
  })
  toolsState = {
    ...toolsState,
    glab: {
      state: 'ready',
      version: '1.40.0',
      hosts: { 'gitlab.example.com': { state: 'ready', account: privateField } },
    },
  }
  const glNone = await send({ action: 'pr', project, version: glVer })
  assert.equal(glNone.kind, 'none')
  assert.equal(glNone.provider, 'gitlab')
  assert.equal(glNone.canCreate, false)
  assert.equal(glNone.blockReason, 'gitlabReadOnly')

  // Open PR projects canonicalUrl safely; merged PR strips Checks and Review.
  current = remoteStatus
  await load()
  const prOpenVer = token
  currentPr = {
    provider: 'github',
    url: 'https://github.com/octo/kettu/pull/42?token=' + privateField,
    owner: 'octo',
    repo: 'kettu',
    number: 42,
    title: 'Add git graph',
    state: 'open',
    head: 'feat/git-graph',
    base: 'main',
    author: { login: 'octocat', name: privateField, bot: false },
    review: 'approved',
    mergeable: 'clean',
    additions: 120,
    deletions: 15,
    changedFiles: 4,
    checks: {
      state: 'passing',
      passed: 2,
      failed: 0,
      pending: 0,
      runs: [
        {
          name: 'unit-tests',
          outcome: 'passed',
          url: 'https://example.test/' + privateField,
          startedAt: 1,
          completedAt: 2,
        },
      ],
    },
    createdAt: 1,
    updatedAt: 2,
    mergedAt: null,
    closedAt: null,
  }
  const prView = await send({ action: 'pr', project, version: prOpenVer })
  assert.equal(prView.kind, 'pr')
  assert.equal(prView.number, 42)
  assert.equal(prView.author, 'octocat')
  assert.equal(prView.canonicalUrl, 'https://github.com/octo/kettu/pull/42')
  assert.equal(prView.checks.runs.length, 1)
  assert.equal('url' in prView, false)
  assert.equal('url' in prView.checks.runs[0], false)

  currentPr = { ...currentPr, state: 'merged' }
  const mergedView = await send({ action: 'pr', project, version: prOpenVer })
  assert.equal(mergedView.state, 'merged')
  assert.equal(mergedView.review, null)
  assert.deepEqual(mergedView.checks, { state: 'none', passed: 0, failed: 0, pending: 0, runs: [] })
  currentPr = null

  // GitHub PR creation happy path + expected target + single-use token + preflight rejections.
  const prReadyStatus = {
    ...remoteStatus,
    head: { branch: 'feature', oid, detached: false },
    defaultBranch: 'main',
    upstream: { name: 'origin/feature', ahead: 0, behind: 0 },
    push: {
      kind: 'remote',
      remote: 'origin',
      branch: 'feature',
      setUpstream: false,
      github: { owner: 'octo', repo: 'kettu' },
    },
  }
  const expectedTarget = {
    headBranch: 'feature',
    headOid: oid,
    baseRepo: 'octo/kettu',
    headRepo: 'octo/kettu',
    headRef: 'feature',
  }
  current = prReadyStatus
  await load()
  const readyVer = token
  const readyPr = await send({ action: 'pr', project, version: readyVer })
  assert.equal(readyPr.kind, 'none')
  assert.equal(readyPr.canCreate, true)
  assert.equal(readyPr.defaultBase, 'main')
  assert.deepEqual(readyPr.target, expectedTarget)
  assert.equal(typeof readyPr.confirmToken, 'string')

  // Reject unconfirmed, blank title, secret in body, same branch, and unlisted base.
  for (const badCreate of [
    {
      action: 'createPr',
      project,
      version: readyVer,
      confirmed: false,
      confirmToken: readyPr.confirmToken,
      title: 'Add PR support',
      body: 'Summary',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    },
    {
      action: 'createPr',
      project,
      version: readyVer,
      confirmed: true,
      confirmToken: readyPr.confirmToken,
      title: '   ',
      body: 'Summary',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    },
    {
      action: 'createPr',
      project,
      version: readyVer,
      confirmed: true,
      confirmToken: readyPr.confirmToken,
      title: 'Add PR support',
      body: 'token=hidden-secret-value',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    },
  ]) {
    await invalid(badCreate)
  }
  await assert.rejects(
    send({
      action: 'createPr',
      project,
      version: readyVer,
      confirmed: true,
      confirmToken: readyPr.confirmToken,
      title: 'Same branch blocked',
      body: '',
      base: 'feature',
      draft: false,
      expected: expectedTarget,
    }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    send({
      action: 'createPr',
      project,
      version: readyVer,
      confirmed: true,
      confirmToken: readyPr.confirmToken,
      title: 'Unlisted base blocked',
      body: '',
      base: 'nonexistent',
      draft: false,
      expected: expectedTarget,
    }),
    { code: 'operation_restricted' },
  )
  assert.equal(count('git.createPullRequest'), 0)

  // Valid confirmed createPr passes exact expected target and consumes single-use token.
  let seenCreateParams = null
  createPrHandler = async (params) => {
    seenCreateParams = params
    return {
      provider: 'github',
      url: 'https://github.com/octo/kettu/pull/99?secret=' + privateField,
      owner: 'octo',
      repo: 'kettu',
      number: 99,
      title: params.title,
      state: params.draft ? 'draft' : 'open',
      head: params.expected.headRef,
      base: params.base,
      author: { login: 'octocat', name: privateField, bot: false },
      review: null,
      mergeable: 'unknown',
      additions: 10,
      deletions: 2,
      changedFiles: 1,
      checks: { state: 'none', passed: 0, failed: 0, pending: 0, runs: [] },
      createdAt: 1,
      updatedAt: 2,
      mergedAt: null,
      closedAt: null,
    }
  }
  const createdResp = await send({
    action: 'createPr',
    project,
    version: readyVer,
    confirmed: true,
    confirmToken: readyPr.confirmToken,
    title: '  Add W19 PR support  ',
    body: 'Detailed summary',
    base: 'main',
    draft: true,
    expected: expectedTarget,
  })
  assert.equal(createdResp.kind, 'created')
  assert.equal(createdResp.pr.number, 99)
  assert.equal(createdResp.pr.state, 'draft')
  assert.equal(createdResp.pr.canonicalUrl, 'https://github.com/octo/kettu/pull/99')
  assert.deepEqual(seenCreateParams, {
    projectPath: project,
    title: 'Add W19 PR support',
    body: 'Detailed summary',
    base: 'main',
    draft: true,
    expected: expectedTarget,
  })
  // Replaying the same confirmToken is rejected even on a fresh view.
  await load()
  await assert.rejects(
    send({
      action: 'createPr',
      project,
      version: token,
      confirmed: true,
      confirmToken: readyPr.confirmToken,
      title: 'Replay attempt',
      body: '',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    }),
    { code: 'operation_restricted' },
  )

  // Preflight rejects drifted OID, gh signed out, existing PR, or missing base before calling createPullRequest.
  const createCountBeforeGuards = count('git.createPullRequest')
  // 1) Drifted OID
  current = prReadyStatus
  await load()
  const vDrift = token
  const pDrift = await send({ action: 'pr', project, version: vDrift })
  current = { ...prReadyStatus, head: { ...prReadyStatus.head, oid: graphOid } }
  await assert.rejects(
    send({
      action: 'createPr',
      project,
      version: vDrift,
      confirmed: true,
      confirmToken: pDrift.confirmToken,
      title: 'Drifted',
      body: '',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    }),
    { code: 'operation_restricted' },
  )
  // 2) gh signed out mid-flight
  current = prReadyStatus
  await load()
  const vAuth = token
  const pAuth = await send({ action: 'pr', project, version: vAuth })
  toolsState = { ...toolsState, gh: { state: 'signed-out', version: '2.60.0', account: null } }
  await assert.rejects(
    send({
      action: 'createPr',
      project,
      version: vAuth,
      confirmed: true,
      confirmToken: pAuth.confirmToken,
      title: 'Signed out',
      body: '',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    }),
    { code: 'auth_required' },
  )
  toolsState = { ...toolsState, gh: { state: 'ready', version: '2.60.0', account: privateField } }
  // 3) Existing PR appeared before create
  await load()
  const vExist = token
  const pExist = await send({ action: 'pr', project, version: vExist })
  currentPr = {
    ...createdResp.pr,
    owner: 'octo',
    repo: 'kettu',
    url: 'https://github.com/octo/kettu/pull/99',
  }
  await assert.rejects(
    send({
      action: 'createPr',
      project,
      version: vExist,
      confirmed: true,
      confirmToken: pExist.confirmToken,
      title: 'Duplicate',
      body: '',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    }),
    { code: 'conflict' },
  )
  currentPr = null
  // 4) Base branch disappeared before create
  await load()
  const vBase = token
  const pBase = await send({ action: 'pr', project, version: vBase })
  branchFixtures = {
    branches: [{ name: 'feature', current: true, oid, committedAt: 2000, worktree: null }],
    remoteBranches: [],
    remotes: [],
  }
  current = { ...prReadyStatus, defaultBranch: null }
  await assert.rejects(
    send({
      action: 'createPr',
      project,
      version: vBase,
      confirmed: true,
      confirmToken: pBase.confirmToken,
      title: 'Missing base',
      body: '',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    }),
    { code: 'operation_restricted' },
  )
  branchFixtures = undefined
  assert.equal(count('git.createPullRequest'), createCountBeforeGuards)

  // Post-dispatch failure returns uncertain without leaking raw exception text.
  current = prReadyStatus
  await load()
  const vUncertain = token
  const pUncertain = await send({ action: 'pr', project, version: vUncertain })
  createPrHandler = async () => {
    throw new Error('network timeout ' + privateField)
  }
  assert.deepEqual(
    await send({
      action: 'createPr',
      project,
      version: vUncertain,
      confirmed: true,
      confirmToken: pUncertain.confirmToken,
      title: 'Uncertain publish',
      body: '',
      base: 'main',
      draft: false,
      expected: expectedTarget,
    }),
    { kind: 'uncertain' },
  )
  createPrHandler = undefined

  // Unsupported remote returns unsupported without calling git.currentPullRequest.
  const prCallsBefore = count('git.currentPullRequest')
  current = status
  await load()
  assert.deepEqual(await send({ action: 'pr', project, version: token }), { kind: 'unsupported' })
  assert.equal(count('git.currentPullRequest'), prCallsBefore)

  // W16 workspace routing: regular Git uses ctx.workspace (distinct from main project),
  // unready/detached rows are rejected without falling back to ctx.project, while composer
  // workspace* actions stay bound to ctx.project.
  current = { ...remoteStatus, repo: { root: worktreeSubdir, gitDir: privateField } }
  const wtSnap = await send({ action: 'status', project: worktreeSubdir }, 9)
  assert.equal(wtSnap.kind, 'repo')
  assert.equal(wtSnap.workspacePrefix, null)
  // Subdirectory workspace inside a Git repo projects only the safe relative prefix.
  const wtRepoRoot = '/registered/.kettu/worktrees/feat-a'
  current = { ...remoteStatus, repo: { root: wtRepoRoot, gitDir: privateField } }
  const subSnap = await send({ action: 'status', project: worktreeSubdir }, 9)
  assert.equal(subSnap.kind, 'repo')
  assert.equal(subSnap.workspacePrefix, 'packages/app')
  assert.equal(JSON.stringify(subSnap).includes(wtRepoRoot), false)
  current = { ...remoteStatus, repo: { root: worktreeSubdir, gitDir: privateField } }
  await send({ action: 'status', project: worktreeSubdir }, 9)
  const wtVer = token
  assert.equal(calls.at(-2)[1].projectPath, worktreeSubdir)
  assert.equal(calls.at(-1)[1].projectPath, worktreeSubdir)
  // Row 9 is bound to worktreeSubdir; passing main project must be rejected (no silent fallback).
  const callsBeforeMismatch = calls.length
  await assert.rejects(send({ action: 'status', project }, 9), { code: 'request_failed' })
  assert.equal(calls.length, callsBeforeMismatch)
  // Unready worktree row (not in rowWorkspaces) is rejected without hitting git.status.
  await assert.rejects(send({ action: 'status', project }, 10), { code: 'request_failed' })
  assert.equal(calls.length, callsBeforeMismatch)
  // Composer workspace* actions still use ctx.project even for row 10 whose worktree isn't ready.
  const composerWs = await send({ action: 'workspace', project }, 10)
  assert.equal(composerWs.kind, 'repo')
  assert.equal(calls.at(-2)[1].projectPath, project)
  // git.changed events for worktreeSubdir notify row 9 and not main project listeners.
  events.length = 0
  service.receive({
    type: 'git.changed',
    status: { ...current, projectPath: project, updatedAt: 50 },
  })
  assert.equal(
    events.some(([id, ev]) => id === 9 && ev.action === 'changed'),
    false,
  )
  service.receive({
    type: 'git.changed',
    status: { ...current, projectPath: worktreeSubdir, updatedAt: 51 },
  })
  assert.deepEqual(events.at(-1), [
    9,
    { action: 'changed', project: worktreeSubdir, version: wtVer },
  ])
  // Detaching row 9 between status and confirmed write aborts preflight without executing git write.
  await send({ action: 'status', project: worktreeSubdir }, 9)
  const wtCommitVer = token
  rowWorkspaces.set(9, new Set([other]))
  const commitsBeforeDetach = count('git.commitChanges')
  await assert.rejects(
    send(
      {
        action: 'commit',
        project: worktreeSubdir,
        version: wtCommitVer,
        confirmed: true,
        message: 'blocked after rebind',
        paths: ['new.txt'],
      },
      9,
    ),
    { code: 'request_failed' },
  )
  // Also test row detaching during preflight right after handle() resolves workspace:
  rowWorkspaces.set(9, new Set([worktreeSubdir]))
  await send({ action: 'status', project: worktreeSubdir }, 9)
  const wtPreflightVer = token
  let revokeOnChanges = false
  const origWorkspace = service.ctx.workspace
  service.ctx.workspace = (id, path) => {
    const resolved = origWorkspace(id, path)
    if (revokeOnChanges && id === 9) {
      revokeOnChanges = false
      rowWorkspaces.delete(9)
    }
    return resolved
  }
  revokeOnChanges = true
  await assert.rejects(
    send(
      {
        action: 'commit',
        project: worktreeSubdir,
        version: wtPreflightVer,
        confirmed: true,
        message: 'blocked mid preflight',
        paths: ['new.txt'],
      },
      9,
    ),
    { code: 'operation_restricted' },
  )
  service.ctx.workspace = origWorkspace
  assert.equal(count('git.commitChanges'), commitsBeforeDetach)
  // Row detaching mid status load returns stale and does not cache a writable view.
  rowWorkspaces.set(9, new Set([worktreeSubdir]))
  detachDuringLoad = true
  assert.deepEqual(await send({ action: 'status', project: worktreeSubdir }, 9), { kind: 'stale' })
  detachDuringLoad = false
  // Missing ctx.workspace in production must NEVER fall back to ctx.project.
  const brokenService = new GitService({
    port: {
      async request() {
        assert.fail('must not call host port without ctx.workspace')
      },
    },
    project: (p) => p,
    emit: () => {},
  })
  await assert.rejects(brokenService.handle(7, 1, { action: 'status', project }), {
    code: 'request_failed',
  })

  await service.close()
  assert.deepEqual(
    calls.filter(([name]) => name === 'git.unwatch').map(([, p]) => [p.projectPath, p.watcher]),
    [
      [project, 'gpui-git'],
      [other, 'gpui-git'],
      [project, 'gpui-git'],
      [worktreeSubdir, 'gpui-git'],
      [project, 'gpui-composer'],
    ],
  )
}

export async function verifyMultiRepo(GitService) {
  const container = '/container-workspace'
  const childWeb = '/container-workspace/packages/web'
  const childApi = '/container-workspace/packages/api'
  const childUnauthorized = '/container-workspace/packages/secret'
  const externalAdded = '/external/shared'
  const externalMissing = '/external/missing'
  const outsideRogue = '/outside/rogue'
  const mainRepo = '/mono-root'
  const mainChild = '/mono-root/services/worker'
  const singleRepo = '/single-repo'
  const worktreeDir = '/mono-root/.kettu/worktrees/wt-1'
  const worktreeChild = '/mono-root/.kettu/worktrees/wt-1/services/worker'
  const privateField = 'private-subrepo-field'
  const webOid = '1'.repeat(40)
  const rootOid = '2'.repeat(40)

  const calls = []
  const events = []
  const projectMap = new Map([
    [
      container,
      {
        path: container,
        name: 'container-workspace',
        missing: false,
        archivedAt: null,
        repositories: [
          { path: container, name: 'container-workspace', source: 'root', git: false },
          { path: childWeb, name: 'web', source: 'discovered', git: true },
          { path: childApi, name: 'api', source: 'discovered', git: true },
          { path: externalAdded, name: 'shared', source: 'added', git: true },
          { path: externalMissing, name: 'missing-ext', source: 'added', git: true, missing: true },
        ],
      },
    ],
    [
      mainRepo,
      {
        path: mainRepo,
        name: 'mono-root',
        missing: false,
        archivedAt: null,
        repositories: [
          { path: mainRepo, name: 'mono-root', source: 'root', git: true },
          { path: mainChild, name: 'worker', source: 'discovered', git: true },
        ],
      },
    ],
    [
      singleRepo,
      {
        path: singleRepo,
        name: 'single-repo',
        missing: false,
        archivedAt: null,
        repositories: [{ path: singleRepo, name: 'single-repo', source: 'root', git: true }],
      },
    ],
  ])
  const rowWorkspaces = new Map([
    [1, new Set([container, mainRepo, singleRepo])],
    [2, new Set([worktreeDir])],
  ])

  const makeStatus = (projectPath, repoRoot, branch, oid, updatedAt = 1) => ({
    projectPath,
    repo: repoRoot ? { root: repoRoot, gitDir: privateField } : null,
    head: repoRoot
      ? { branch, oid, detached: false }
      : { branch: null, oid: null, detached: false },
    defaultBranch: repoRoot ? 'main' : null,
    upstream: repoRoot
      ? { name: `origin/${branch}`, ahead: 1, behind: 0, extra: privateField }
      : null,
    changes: {
      staged: 0,
      unstaged: repoRoot ? 1 : 0,
      untracked: 0,
      conflicted: 0,
      insertions: 2,
      deletions: 1,
    },
    remote: repoRoot ? { name: 'origin', url: privateField } : null,
    push: repoRoot ? { kind: 'remote', remote: 'origin', branch, setUpstream: false } : undefined,
    commits: repoRoot
      ? [{ oid, subject: `commit in ${branch}`, pushed: false, extra: privateField }]
      : [],
    operation: null,
    stale: false,
    updatedAt,
  })

  const service = new GitService({
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'git.status':
            if (params.projectPath === container) return makeStatus(container, null, null, null)
            if (params.projectPath === childWeb)
              return makeStatus(childWeb, childWeb, 'feat/web', webOid, 10)
            if (params.projectPath === externalAdded)
              return makeStatus(externalAdded, externalAdded, 'main', webOid, 11)
            if (params.projectPath === mainRepo)
              return makeStatus(mainRepo, mainRepo, 'main', rootOid, 20)
            if (params.projectPath === mainChild)
              return makeStatus(mainChild, mainChild, 'worker-dev', webOid, 21)
            if (params.projectPath === singleRepo)
              return makeStatus(singleRepo, singleRepo, 'main', rootOid, 30)
            if (params.projectPath === worktreeDir)
              return makeStatus(worktreeDir, worktreeDir, 'wt-1', rootOid, 40)
            if (params.projectPath === worktreeChild)
              return makeStatus(worktreeChild, worktreeChild, 'wt-child', webOid, 41)
            return assert.fail(`Unexpected git.status path: ${params.projectPath}`)
          case 'git.changes':
            return [
              {
                path: params.projectPath === mainRepo ? 'root.ts' : 'src/app.ts',
                oldPath: null,
                status: 'modified',
                insertions: 2,
                deletions: 1,
                extra: privateField,
              },
            ]
          case 'git.repositories':
            if (params.projectPath === container) {
              return [
                {
                  root: childWeb,
                  name: 'web',
                  source: 'discovered',
                  branch: 'feat/web',
                  upstream: 'origin/feat/web',
                  ahead: 1,
                  behind: 0,
                  changed: 2,
                  github: { owner: 'octo', repo: 'web' },
                },
                {
                  root: childApi,
                  name: 'api',
                  source: 'discovered',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
                {
                  root: childUnauthorized,
                  name: 'secret',
                  source: 'discovered',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
                {
                  root: `${container}/../escape`,
                  name: 'escape',
                  source: 'discovered',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
                {
                  root: outsideRogue,
                  name: 'rogue',
                  source: 'discovered',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
                {
                  root: externalAdded,
                  name: 'shared',
                  source: 'added',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 1,
                  github: null,
                },
                {
                  root: externalMissing,
                  name: 'missing-ext',
                  source: 'added',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
              ]
            }
            if (params.projectPath === mainRepo) {
              return [
                {
                  root: mainRepo,
                  name: 'mono-root',
                  source: 'root',
                  branch: 'main',
                  upstream: 'origin/main',
                  ahead: 0,
                  behind: 0,
                  changed: 1,
                  github: null,
                },
                {
                  root: mainChild,
                  name: 'worker',
                  source: 'discovered',
                  branch: 'worker-dev',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 1,
                  github: null,
                },
              ]
            }
            if (params.projectPath === singleRepo) {
              return [
                {
                  root: singleRepo,
                  name: 'single-repo',
                  source: 'root',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
              ]
            }
            if (params.projectPath === worktreeDir) {
              return [
                {
                  root: worktreeDir,
                  name: 'wt-1',
                  source: 'root',
                  branch: 'wt-1',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 1,
                  github: null,
                },
                {
                  root: worktreeChild,
                  name: 'worker',
                  source: 'discovered',
                  branch: 'wt-child',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 1,
                  github: null,
                },
                // Attempt to escape worktree into main repo or external added repo:
                {
                  root: mainRepo,
                  name: 'mono-root',
                  source: 'added',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
                {
                  root: externalAdded,
                  name: 'shared',
                  source: 'added',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
              ]
            }
            return assert.fail(`Unexpected git.repositories path: ${params.projectPath}`)
          case 'git.commit':
            return {
              oid: params.oid,
              subject: 'subrepo commit',
              body: 'commit detail',
              authorName: 'Sub Author',
              authorEmail: privateField,
              authoredAt: 1700000000000,
              files: [
                {
                  path: 'src/history.ts',
                  oldPath: null,
                  status: 'modified',
                  insertions: 1,
                  deletions: 0,
                  extra: privateField,
                },
              ],
            }
          case 'git.fileDiff':
            return { path: params.path, oldText: 'old\n', newText: 'new\n' }
          case 'git.unwatch':
            return
          default:
            return assert.fail(`Unexpected host method in multi-repo test: ${method}`)
        }
      },
    },
    project: (p) => p,
    workspace(id, p) {
      const allowed = rowWorkspaces.get(id)
      if (!allowed || typeof p !== 'string' || !allowed.has(p)) {
        throw new Error(privateField)
      }
      return p
    },
    projectDirectory: {
      get: (p) => projectMap.get(p),
    },
    emit: (id, data) => events.push([id, data]),
  })

  let token = 0
  const send = async (data, id = 1) => {
    const result = await service.handle(id, ++token, data)
    const serialized = JSON.stringify(result)
    assert(!serialized.includes(privateField), 'private host field leaked')
    assert(!serialized.includes(childWeb), 'raw child repo path leaked')
    assert(!serialized.includes(externalAdded), 'raw external repo path leaked')
    assert(!serialized.includes(mainChild), 'raw mono child path leaked')
    assert(!serialized.includes(worktreeChild), 'raw worktree child path leaked')
    return result
  }

  // 1. Non-repo container root discovers authorized sub-repos and exposes opaque handles.
  const emptySnap = await send({ action: 'status', project: container })
  assert.deepEqual(emptySnap, { kind: 'empty' })
  const containerVer = token
  const repos = await send({ action: 'repositories', project: container, version: containerVer })
  assert.equal(repos.rootIsRepo, false)
  assert.equal(repos.showSwitcher, true)
  assert.deepEqual(
    repos.repositories.map((r) => [r.name, r.location, r.source, r.isRoot, r.upstream]),
    [
      ['web', 'packages/web', 'discovered', false, 'origin/feat/web'],
      ['api', 'packages/api', 'discovered', false, null],
      ['shared', null, 'added', false, null],
    ],
  )
  const webHandle = repos.repositories[0].handle
  assert.match(webHandle, /^[0-9a-f]{32}$/)

  // Arbitrary paths or forged handles are strictly rejected.
  await assert.rejects(
    send({ action: 'subrepoStatus', project: container, version: containerVer, handle: childWeb }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    send({
      action: 'subrepoStatus',
      project: container,
      version: containerVer,
      handle: 'f'.repeat(32),
    }),
    { code: 'invalid_request' },
  )

  // Read-only sub-repo status, commit details, and file diff work through the opaque handle.
  const subSnap = await send({
    action: 'subrepoStatus',
    project: container,
    version: containerVer,
    handle: webHandle,
  })
  assert.equal(subSnap.kind, 'repo')
  assert.equal(subSnap.handle, webHandle)
  assert.equal(subSnap.branch, 'feat/web')
  assert.equal('push' in subSnap, false)
  assert.equal(calls.at(-2)[0], 'git.status')
  assert.deepEqual(calls.at(-2)[1], { projectPath: childWeb, watcher: 'gpui-git-subrepo' })

  const subDiff = await send({
    action: 'subrepoDiff',
    project: container,
    version: containerVer,
    handle: webHandle,
    path: 'src/app.ts',
    oid: null,
  })
  assert.equal(subDiff.kind, 'text')
  await assert.rejects(
    send({
      action: 'subrepoDiff',
      project: container,
      version: containerVer,
      handle: webHandle,
      path: '../escape.ts',
      oid: null,
    }),
    { code: 'invalid_request' },
  )

  const subDetail = await send({
    action: 'subrepoDetails',
    project: container,
    version: containerVer,
    handle: webHandle,
    oid: webOid,
  })
  assert.equal(subDetail.oid, webOid)
  const subCommitDiff = await send({
    action: 'subrepoDiff',
    project: container,
    version: containerVer,
    handle: webHandle,
    path: 'src/history.ts',
    oid: webOid,
  })
  assert.equal(subCommitDiff.kind, 'text')

  // Writes against non-repo container root or with a sub-repo handle are strictly rejected.
  for (const blocked of [
    {
      action: 'commit',
      project: container,
      version: containerVer,
      confirmed: true,
      message: 'nope',
      paths: ['src/app.ts'],
    },
    {
      action: 'commit',
      project: container,
      version: containerVer,
      handle: webHandle,
      confirmed: true,
      message: 'nope',
      paths: ['src/app.ts'],
    },
    {
      action: 'push',
      project: container,
      version: containerVer,
      confirmed: true,
      remote: 'origin',
      branch: 'feat/web',
    },
  ]) {
    await assert.rejects(send(blocked), { code: 'invalid_request' })
  }

  // Revoking project (archived/missing) blocks further sub-repo reads immediately.
  projectMap.get(container).archivedAt = Date.now()
  await assert.rejects(
    send({
      action: 'subrepoStatus',
      project: container,
      version: containerVer,
      handle: webHandle,
    }),
    { code: 'operation_restricted' },
  )
  projectMap.get(container).archivedAt = null

  // 2. Multi-repo with Git root isolates sub-repo changes from root view.
  const mainSnap = await send({ action: 'status', project: mainRepo })
  assert.equal(mainSnap.kind, 'repo')
  const mainVer = token
  // Previous sub-repo watcher was cleaned up when loading new root status.
  assert.equal(
    calls.some(
      ([m, p]) =>
        m === 'git.unwatch' && p.projectPath === childWeb && p.watcher === 'gpui-git-subrepo',
    ),
    true,
  )
  const mainRepos = await send({ action: 'repositories', project: mainRepo, version: mainVer })
  assert.equal(mainRepos.rootIsRepo, true)
  assert.equal(mainRepos.showSwitcher, true)
  assert.equal(mainRepos.repositories[0].isRoot, true)
  assert.equal(mainRepos.repositories[0].handle, null)
  assert.equal(mainRepos.repositories[0].upstream, 'origin/main')
  const childHandle = mainRepos.repositories[1].handle
  assert.match(childHandle, /^[0-9a-f]{32}$/)
  await send({
    action: 'subrepoStatus',
    project: mainRepo,
    version: mainVer,
    handle: childHandle,
  })
  events.length = 0
  service.receive({
    type: 'git.changed',
    status: makeStatus(mainChild, mainChild, 'worker-dev', webOid, 99),
  })
  assert.deepEqual(events, [
    [1, { action: 'subrepoChanged', project: mainRepo, version: mainVer, handle: childHandle }],
  ])
  // Root view stays intact after sub-repo change and still serves root diffs.
  const rootDiff = await send({
    action: 'diff',
    project: mainRepo,
    version: mainVer,
    path: 'root.ts',
    oid: null,
  })
  assert.equal(rootDiff.kind, 'text')
  // Writes with an extra handle field are still rejected even on a Git root.
  await assert.rejects(
    send({
      action: 'commit',
      project: mainRepo,
      version: mainVer,
      handle: childHandle,
      confirmed: true,
      message: 'cross repo write',
      paths: ['root.ts'],
    }),
    { code: 'invalid_request' },
  )

  // 3. Single-repo project hides the switcher.
  await send({ action: 'status', project: singleRepo })
  const singleVer = token
  const singleRepos = await send({
    action: 'repositories',
    project: singleRepo,
    version: singleVer,
  })
  assert.equal(singleRepos.rootIsRepo, true)
  assert.equal(singleRepos.showSwitcher, false)
  assert.equal(singleRepos.repositories.length, 1)

  // 4. Worktree workspace strictly enforces worktree containment (no main repo / added escape).
  await send({ action: 'status', project: worktreeDir }, 2)
  const wtVer = token
  const wtRepos = await send({ action: 'repositories', project: worktreeDir, version: wtVer }, 2)
  assert.equal(wtRepos.rootIsRepo, true)
  assert.equal(wtRepos.showSwitcher, true)
  assert.deepEqual(
    wtRepos.repositories.map((r) => [r.name, r.location, r.isRoot]),
    [
      ['wt-1', null, true],
      ['worker', 'services/worker', false],
    ],
  )
  const wtChildHandle = wtRepos.repositories[1].handle
  await send(
    { action: 'subrepoStatus', project: worktreeDir, version: wtVer, handle: wtChildHandle },
    2,
  )

  // Stale handle from row 1 cannot be used on row 2.
  await assert.rejects(
    send({ action: 'subrepoStatus', project: worktreeDir, version: wtVer, handle: childHandle }, 2),
    { code: 'invalid_request' },
  )

  await service.close()
  assert.equal(
    calls.some(
      ([m, p]) =>
        m === 'git.unwatch' && p.projectPath === worktreeChild && p.watcher === 'gpui-git-subrepo',
    ),
    true,
  )
}

if (import.meta.main) {
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-git.ts'), {
    ...runnerOptions,
    define: await testKernelDefines(),
  })
  await verifyLiveGit(module.GitService)
  await verifyMultiRepo(module.GitService)
  log('Live git checks passed.')
}
